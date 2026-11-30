//! Running one rule.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use jiff::{Timestamp, Unit};

use super::confirm::{Answer, Request};
use super::effects::{CommandSpec, EffectError, Effects, ExecOutcome, Notification, NotifyOutcome};
use super::facts::{Evaluation, Facts, evaluate};
use super::history::{ItemRecord, RunReason, RunRecord, RunResult};
use super::items::{Items, select};
use crate::manifest::{Action, ExecAction, ForEach, HomeUnknown, NotifyAction, Rule};

/// Tells the time. A trait so tests can pin it.
pub trait Clock {
    /// The current time.
    fn now(&self) -> Timestamp;
}

/// The real time, to the millisecond.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        let now = Timestamp::now();
        // Rounding to a coarser unit cannot fail; keep `now` if it ever does.
        now.round(Unit::Millisecond).unwrap_or(now)
    }
}

/// What a run needs to know besides the rule itself.
#[derive(Clone, Copy)]
pub struct RunContext<'a> {
    /// The user's home directory, for expanding `~`.
    pub home: Option<&'a Path>,
    /// Why the rule is running.
    pub reason: RunReason,
    /// Where the start time comes from.
    pub clock: &'a dyn Clock,
}

/// A rule could not be run, or ran but left no trace.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    /// The action uses `~` and there is no home directory to expand it to.
    /// Nothing was run.
    #[error("rule `{rule}`: {source}")]
    HomeUnknown {
        /// The rule's name.
        rule: String,
        /// The underlying error.
        #[source]
        source: HomeUnknown,
    },
    /// The rule ran, but the run could not be added to the history.
    #[error("rule `{}` ran, but the run was not recorded", record.rule)]
    NotRecorded {
        /// What would have been recorded.
        record: Box<RunRecord>,
        /// Why recording failed.
        #[source]
        source: EffectError,
    },
}

/// What a run uses to look at the world without changing it.
pub struct Senses<'a> {
    /// Facts about the machine, for `when` and `until`.
    pub facts: &'a mut dyn Facts,
    /// The file system, for finding and measuring the items of `for-each`.
    pub items: &'a mut dyn Items,
}

/// Runs `rule` once through `effects` and records the run, whatever its
/// `when` says: this is what `nap run` does.
///
/// A rule whose action fails is still a run: the failure is the record's
/// [`RunResult`], not an `Err`. Errors are for runs that could not start or
/// could not be recorded.
pub fn run_rule(
    rule: &Rule,
    context: RunContext<'_>,
    senses: &mut Senses<'_>,
    effects: &mut dyn Effects,
) -> Result<RunRecord, RunError> {
    let prepared = prepare(rule, context)?;
    let started = (context.clock.now(), Instant::now());
    perform(rule, &prepared, context, started, None, senses, effects)
}

/// Resolves everything an action needs, before starting the clock or
/// touching the world.
fn prepare(rule: &Rule, context: RunContext<'_>) -> Result<Prepared, RunError> {
    Ok(match &rule.action {
        Action::Exec(exec) => {
            let command =
                resolve_command(exec, context.home).map_err(|source| RunError::HomeUnknown {
                    rule: rule.name.to_string(),
                    source,
                })?;
            Prepared::Exec(command)
        }
        Action::Notify(notify) => Prepared::Notify(notification(notify, rule)),
    })
}

/// Carries out a prepared action and records the run as having started at
/// `started`. For a `for-each` rule, `approved` limits the items to those a
/// person said yes to.
fn perform(
    rule: &Rule,
    prepared: &Prepared,
    context: RunContext<'_>,
    started: (Timestamp, Instant),
    approved: Option<&BTreeSet<PathBuf>>,
    senses: &mut Senses<'_>,
    effects: &mut dyn Effects,
) -> Result<RunRecord, RunError> {
    let started_at = started.0;
    let (result, items) = match (prepared, &rule.for_each) {
        (Prepared::Exec(command), Some(for_each)) => {
            let (result, items) = for_each_item(
                for_each, command, context, started_at, approved, senses, effects,
            );
            (result, Some(items))
        }
        (Prepared::Exec(command), None) => (exec_result(effects.exec(command), command), None),
        (Prepared::Notify(notification), _) => (notify_result(effects.notify(notification)), None),
    };
    finish(rule, context, started, result, items, effects)
}

/// Records how a run that started at `started` ended.
fn finish(
    rule: &Rule,
    context: RunContext<'_>,
    started: (Timestamp, Instant),
    result: RunResult,
    items: Option<Vec<ItemRecord>>,
    effects: &mut dyn Effects,
) -> Result<RunRecord, RunError> {
    let (started_at, timer) = started;
    let record = RunRecord {
        rule: rule.name.clone(),
        started_at,
        duration: timer.elapsed(),
        reason: context.reason,
        result,
        items,
    };
    match effects.record(&record) {
        Ok(()) => Ok(record),
        Err(source) => Err(RunError::NotRecorded {
            record: Box::new(record),
            source,
        }),
    }
}

/// Runs `rule`, first asking for a yes if its action has `confirm`.
///
/// A `for-each` rule asks about the items it would run in now, and a yes
/// covers those items only. With no items there is nothing to ask about, so
/// it runs (and does nothing) without asking. The run is recorded as
/// starting when the rule asked.
fn run_confirmed(
    rule: &Rule,
    context: RunContext<'_>,
    senses: &mut Senses<'_>,
    effects: &mut dyn Effects,
) -> Result<RunRecord, RunError> {
    let within = match &rule.action {
        Action::Exec(exec) => exec.confirm.map(|confirm| confirm.within.get()),
        Action::Notify(_) => None,
    };
    let prepared = prepare(rule, context)?;
    let started = (context.clock.now(), Instant::now());
    let (Some(within), Prepared::Exec(command)) = (within, &prepared) else {
        return perform(rule, &prepared, context, started, None, senses, effects);
    };

    let items = match &rule.for_each {
        None => None,
        Some(for_each) => match select(for_each, context.home, started.0, senses.items) {
            Ok(selection) if !selection.selected.is_empty() => Some(selection.selected),
            // Nothing to run in, or the search failed, which the run records.
            _ => return perform(rule, &prepared, context, started, None, senses, effects),
        },
    };
    let request = Request::new(
        rule.name.clone(),
        started.0,
        within,
        command,
        items.as_deref(),
    );
    let result = match effects.confirm(&request) {
        Ok(Answer::Yes) => {
            let approved = request.approved();
            return perform(
                rule,
                &prepared,
                context,
                started,
                approved.as_ref(),
                senses,
                effects,
            );
        }
        Ok(Answer::No) => RunResult::Declined,
        Ok(Answer::None) => RunResult::Unanswered,
        Ok(Answer::Interrupted) => RunResult::Interrupted,
        Err(error) => RunResult::Error {
            message: format!("cannot ask for confirmation: {}", error.chain()),
        },
    };
    finish(rule, context, started, result, None, effects)
}

/// Runs `command` in each selected item in turn, until `until` holds or the
/// items run out. Returns how the run as a whole went and what happened in
/// each item the command ran in.
fn for_each_item(
    for_each: &ForEach,
    command: &CommandSpec,
    context: RunContext<'_>,
    now: Timestamp,
    approved: Option<&BTreeSet<PathBuf>>,
    senses: &mut Senses<'_>,
    effects: &mut dyn Effects,
) -> (RunResult, Vec<ItemRecord>) {
    let mut selection = match select(for_each, context.home, now, senses.items) {
        Ok(selection) => selection,
        Err(error) => {
            return (
                RunResult::Error {
                    message: error.to_string(),
                },
                Vec::new(),
            );
        }
    };

    if let Some(approved) = approved {
        // Items measured again; only those the person saw stay.
        selection
            .selected
            .retain(|candidate| approved.contains(&candidate.path));
    }

    let mut records = Vec::new();
    for candidate in selection.selected {
        if let Some(until) = &for_each.until {
            match evaluate(until, context.home, senses.facts) {
                Ok(evaluation) if evaluation.holds => break,
                Ok(_) => {}
                Err(error) => {
                    let message = format!("cannot evaluate `until`: {error}");
                    return (RunResult::Error { message }, records);
                }
            }
        }

        let path = candidate.path.to_string_lossy().into_owned();
        let mut in_item = command.clone();
        in_item.cwd = Some(candidate.path);
        in_item.env.insert("NAP_ITEM".to_owned(), path.clone());

        let timer = Instant::now();
        let result = exec_result(effects.exec(&in_item), &in_item);
        let interrupted = result == RunResult::Interrupted;
        records.push(ItemRecord {
            path,
            duration: timer.elapsed(),
            result,
        });
        if interrupted {
            return (RunResult::Interrupted, records);
        }
    }

    // One item failing does not stop the others, but it does make the run
    // as a whole a failure.
    let failed = records
        .iter()
        .filter(|record| !matches!(record.result, RunResult::Success | RunResult::DryRun))
        .count();
    let result = if failed > 0 {
        RunResult::ItemsFailed { failed }
    } else if records
        .iter()
        .any(|record| record.result == RunResult::DryRun)
    {
        RunResult::DryRun
    } else {
        RunResult::Success
    };
    (result, records)
}

/// What became of a rule whose trigger fired.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attempt {
    /// The rule ran (or failed trying); this is its record.
    Ran(RunRecord),
    /// The rule's `when` condition did not hold, so nothing was done and
    /// nothing was recorded.
    Skipped(Evaluation),
}

/// Runs `rule` because its trigger fired: only if its `when` condition, if
/// it has one, holds right now, and, if its action has `confirm`, only once
/// a person says yes.
///
/// A condition that cannot be evaluated, because a fact cannot be read, is
/// neither true nor false. The rule does not run, and that is recorded as a
/// failed run so that it gets noticed.
///
/// [`run_rule`] is the unconditional form, for when a person asks.
pub fn run_triggered(
    rule: &Rule,
    context: RunContext<'_>,
    senses: &mut Senses<'_>,
    effects: &mut dyn Effects,
) -> Result<Attempt, RunError> {
    let Some(when) = &rule.when else {
        return run_confirmed(rule, context, senses, effects).map(Attempt::Ran);
    };
    match evaluate(when, context.home, senses.facts) {
        Ok(evaluation) if evaluation.holds => {
            run_confirmed(rule, context, senses, effects).map(Attempt::Ran)
        }
        Ok(evaluation) => Ok(Attempt::Skipped(evaluation)),
        Err(error) => {
            let record = RunRecord {
                rule: rule.name.clone(),
                started_at: context.clock.now(),
                duration: Duration::ZERO,
                reason: context.reason,
                result: RunResult::Error {
                    message: format!("cannot evaluate `when`: {error}"),
                },
                items: None,
            };
            match effects.record(&record) {
                Ok(()) => Ok(Attempt::Ran(record)),
                Err(source) => Err(RunError::NotRecorded {
                    record: Box::new(record),
                    source,
                }),
            }
        }
    }
}

enum Prepared {
    Exec(CommandSpec),
    Notify(Notification),
}

/// The command an `exec` action runs, with `~` expanded. For a rule with
/// `for-each`, the working directory and `NAP_ITEM` are added per item.
pub fn resolve_command(exec: &ExecAction, home: Option<&Path>) -> Result<CommandSpec, HomeUnknown> {
    let mut argv = exec.exec.expand(home)?.into_iter();
    Ok(CommandSpec {
        // `Argv` is never empty, so there is always a program; an empty
        // program would simply fail to start.
        program: argv.next().unwrap_or_else(OsString::new),
        args: argv.collect(),
        cwd: exec.cwd.as_ref().map(|cwd| cwd.expand(home)).transpose()?,
        env: exec
            .env
            .iter()
            .map(|(name, value)| (name.to_string(), value.clone()))
            .collect(),
        timeout: exec.timeout.map(|timeout| timeout.get()),
    })
}

fn notification(notify: &NotifyAction, rule: &Rule) -> Notification {
    Notification {
        title: notify
            .title
            .clone()
            .unwrap_or_else(|| rule.name.to_string()),
        body: notify.notify.clone(),
    }
}

fn exec_result(outcome: Result<ExecOutcome, EffectError>, command: &CommandSpec) -> RunResult {
    match outcome {
        Ok(ExecOutcome::Exited { code: 0 }) => RunResult::Success,
        Ok(ExecOutcome::Exited { code }) => RunResult::Failed { exit_code: code },
        Ok(ExecOutcome::Signaled { signal }) => RunResult::Signaled { signal },
        // A runner only reports a timeout for a command that has one.
        Ok(ExecOutcome::TimedOut) => RunResult::TimedOut {
            timeout: command.timeout.unwrap_or_default(),
        },
        Ok(ExecOutcome::Interrupted) => RunResult::Interrupted,
        Ok(ExecOutcome::NotRun) => RunResult::DryRun,
        Err(error) => RunResult::Error {
            message: error.chain(),
        },
    }
}

fn notify_result(outcome: Result<NotifyOutcome, EffectError>) -> RunResult {
    match outcome {
        Ok(NotifyOutcome::Shown) => RunResult::Success,
        Ok(NotifyOutcome::NotShown) => RunResult::DryRun,
        Err(error) => RunResult::Error {
            message: error.chain(),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::io;
    use std::path::PathBuf;
    use std::time::Duration;

    use super::*;
    use crate::manifest::PowerSource;

    use crate::engine::effects::{DryRun, Planned};
    use crate::engine::facts::testing::FixedFacts;
    use crate::engine::facts::{FactError, Facts};
    use crate::engine::history::HistoryError;
    use crate::engine::items::testing::FixedItems;
    use crate::engine::items::{ItemError, Measured};

    struct FixedClock;

    impl Clock for FixedClock {
        fn now(&self) -> Timestamp {
            "2026-11-28T18:22:03Z".parse().unwrap()
        }
    }

    /// Effects that do nothing but remember what was asked and answer as
    /// scripted.
    #[derive(Default)]
    struct Fake {
        exec: Option<Result<ExecOutcome, EffectError>>,
        /// Outcomes for successive commands, used once `exec` is spent.
        exec_queue: std::collections::VecDeque<ExecOutcome>,
        notify_fails: bool,
        record_fails: bool,
        /// The answer to a request for confirmation; asking fails if none.
        answer: Option<Answer>,
        asked: Vec<Request>,
        executed: Vec<CommandSpec>,
        notified: Vec<Notification>,
        recorded: Vec<RunRecord>,
    }

    impl Fake {
        fn exec(outcome: Result<ExecOutcome, EffectError>) -> Self {
            Self {
                exec: Some(outcome),
                ..Self::default()
            }
        }
    }

    impl Effects for Fake {
        fn exec(&mut self, command: &CommandSpec) -> Result<ExecOutcome, EffectError> {
            self.executed.push(command.clone());
            match self.exec.take() {
                Some(outcome) => outcome,
                None => Ok(self
                    .exec_queue
                    .pop_front()
                    .expect("an exec outcome was scripted")),
            }
        }

        fn notify(&mut self, notification: &Notification) -> Result<NotifyOutcome, EffectError> {
            self.notified.push(notification.clone());
            if self.notify_fails {
                return Err(EffectError::NotifierFailed {
                    tool: "notify-send".into(),
                    detail: "no display".into(),
                });
            }
            Ok(NotifyOutcome::Shown)
        }

        fn record(&mut self, record: &RunRecord) -> Result<(), EffectError> {
            if self.record_fails {
                let source = io::Error::from(io::ErrorKind::PermissionDenied);
                return Err(HistoryError::Write {
                    path: PathBuf::from("/state/history.jsonl"),
                    source,
                }
                .into());
            }
            self.recorded.push(record.clone());
            Ok(())
        }

        fn confirm(&mut self, request: &Request) -> Result<Answer, EffectError> {
            self.asked.push(request.clone());
            self.answer.ok_or_else(|| EffectError::NotifierFailed {
                tool: "notify-send".into(),
                detail: "no display".into(),
            })
        }
    }

    fn rule(body: &str) -> Rule {
        let text = format!("[[rule]]\nname = \"tidy\"\ntrigger = \"manual\"\n{body}\n");
        crate::manifest::load_str("nap.toml", text)
            .unwrap()
            .into_config()
            .rules
            .remove(0)
    }

    fn run(rule: &Rule, effects: &mut dyn Effects) -> Result<RunRecord, RunError> {
        run_with(
            rule,
            &mut FixedFacts::default(),
            &mut FixedItems::default(),
            effects,
        )
    }

    fn run_with(
        rule: &Rule,
        facts: &mut dyn Facts,
        items: &mut FixedItems,
        effects: &mut dyn Effects,
    ) -> Result<RunRecord, RunError> {
        let context = RunContext {
            home: Some(Path::new("/home/nap")),
            reason: RunReason::Manual,
            clock: &FixedClock,
        };
        run_rule(rule, context, &mut Senses { facts, items }, effects)
    }

    const EXEC: &str = r#"action = {
        exec = ["~/bin/tool", "-r", "~/code", "plain"],
        cwd = "~/code",
        timeout = "30m",
        env = { NO_COLOR = "1" },
    }"#;

    #[test]
    fn exec_resolves_the_command_and_records_success() {
        let mut fake = Fake::exec(Ok(ExecOutcome::Exited { code: 0 }));
        let record = run(&rule(EXEC), &mut fake).unwrap();

        assert_eq!(
            fake.executed,
            [CommandSpec {
                program: "/home/nap/bin/tool".into(),
                args: vec!["-r".into(), "/home/nap/code".into(), "plain".into()],
                cwd: Some(PathBuf::from("/home/nap/code")),
                env: BTreeMap::from([("NO_COLOR".to_owned(), "1".to_owned())]),
                timeout: Some(Duration::from_secs(1800)),
            }]
        );
        assert_eq!(record.rule.as_str(), "tidy");
        assert_eq!(record.started_at, FixedClock.now());
        assert_eq!(record.reason, RunReason::Manual);
        assert_eq!(record.result, RunResult::Success);
        assert_eq!(fake.recorded, [record]);
    }

    #[test]
    fn a_bare_command_inherits_everything() {
        let mut fake = Fake::exec(Ok(ExecOutcome::Exited { code: 0 }));
        run(&rule(r#"action = { exec = ["true"] }"#), &mut fake).unwrap();
        assert_eq!(
            fake.executed,
            [CommandSpec {
                program: "true".into(),
                args: vec![],
                cwd: None,
                env: BTreeMap::new(),
                timeout: None
            }]
        );
    }

    #[test]
    fn every_way_a_command_can_end_is_recorded() {
        let spawn_error = EffectError::Spawn {
            program: "/home/nap/bin/tool".into(),
            source: io::Error::new(io::ErrorKind::NotFound, "No such file or directory"),
        };
        let cases = [
            (
                Ok(ExecOutcome::Exited { code: 3 }),
                RunResult::Failed { exit_code: 3 },
            ),
            (
                Ok(ExecOutcome::Signaled { signal: 9 }),
                RunResult::Signaled { signal: 9 },
            ),
            (
                Ok(ExecOutcome::TimedOut),
                RunResult::TimedOut {
                    timeout: Duration::from_secs(1800),
                },
            ),
            (Ok(ExecOutcome::Interrupted), RunResult::Interrupted),
            (
                Err(spawn_error),
                RunResult::Error {
                    message: "cannot start `/home/nap/bin/tool`: No such file or directory".into(),
                },
            ),
        ];
        for (outcome, expected) in cases {
            let mut fake = Fake::exec(outcome);
            let record = run(&rule(EXEC), &mut fake).unwrap();
            assert_eq!(record.result, expected);
            assert_eq!(fake.recorded, [record]);
        }
    }

    #[test]
    fn notify_uses_the_rule_name_as_the_default_title() {
        let mut fake = Fake::default();
        let record = run(
            &rule(r#"action = { notify = "Disk is almost full" }"#),
            &mut fake,
        )
        .unwrap();
        assert_eq!(
            fake.notified,
            [Notification {
                title: "tidy".into(),
                body: "Disk is almost full".into()
            }]
        );
        assert_eq!(record.result, RunResult::Success);
        assert_eq!(fake.recorded, [record]);
        assert!(fake.executed.is_empty());

        let mut fake = Fake::default();
        run(
            &rule(r#"action = { notify = "Disk is almost full", title = "Nap" }"#),
            &mut fake,
        )
        .unwrap();
        assert_eq!(
            fake.notified,
            [Notification {
                title: "Nap".into(),
                body: "Disk is almost full".into()
            }]
        );
    }

    #[test]
    fn a_notification_that_fails_is_a_recorded_error() {
        let mut fake = Fake {
            notify_fails: true,
            ..Fake::default()
        };
        let record = run(&rule(r#"action = { notify = "hi" }"#), &mut fake).unwrap();
        assert_eq!(
            record.result,
            RunResult::Error {
                message: "`notify-send` could not show the notification: no display".into()
            }
        );
        assert_eq!(fake.recorded, [record]);
    }

    #[test]
    fn nothing_happens_when_tilde_cannot_be_expanded() {
        let mut fake = Fake::default();
        let context = RunContext {
            home: None,
            reason: RunReason::Manual,
            clock: &FixedClock,
        };
        let mut senses = Senses {
            facts: &mut FixedFacts::default(),
            items: &mut FixedItems::default(),
        };
        let error = run_rule(&rule(EXEC), context, &mut senses, &mut fake).unwrap_err();
        assert_eq!(
            error.to_string(),
            "rule `tidy`: cannot expand `~`: the home directory is unknown"
        );
        assert!(fake.executed.is_empty() && fake.recorded.is_empty());
    }

    #[test]
    fn a_run_that_cannot_be_recorded_is_an_error_that_keeps_the_record() {
        let mut fake = Fake {
            record_fails: true,
            ..Fake::exec(Ok(ExecOutcome::Exited { code: 0 }))
        };
        let error = run(&rule(EXEC), &mut fake).unwrap_err();
        assert_eq!(
            error.to_string(),
            "rule `tidy` ran, but the run was not recorded"
        );
        let RunError::NotRecorded { record, source } = error else {
            panic!("expected NotRecorded")
        };
        assert_eq!(record.result, RunResult::Success);
        assert_eq!(
            source.chain(),
            "cannot record the run in `/state/history.jsonl`: permission denied"
        );
    }

    const CONDITIONAL: &str = r#"when = { disk-free = { below = "30GiB" } }
action = { exec = ["true"] }"#;

    fn triggered(
        rule: &Rule,
        facts: &mut FixedFacts,
        effects: &mut dyn Effects,
    ) -> Result<Attempt, RunError> {
        let context = RunContext {
            home: Some(Path::new("/home/nap")),
            reason: RunReason::Every,
            clock: &FixedClock,
        };
        let mut items = FixedItems::default();
        run_triggered(
            rule,
            context,
            &mut Senses {
                facts,
                items: &mut items,
            },
            effects,
        )
    }

    #[test]
    fn a_triggered_rule_without_a_condition_just_runs() {
        let mut fake = Fake::exec(Ok(ExecOutcome::Exited { code: 0 }));
        let mut facts = FixedFacts::new(500, PowerSource::Battery);
        let attempt = triggered(
            &rule(r#"action = { exec = ["true"] }"#),
            &mut facts,
            &mut fake,
        )
        .unwrap();
        let Attempt::Ran(record) = attempt else {
            panic!("expected a run")
        };
        assert_eq!(
            (record.reason, &record.result),
            (RunReason::Every, &RunResult::Success)
        );
        assert!(
            facts.asked.is_empty(),
            "facts were read for a rule with no condition"
        );
    }

    #[test]
    fn a_triggered_rule_runs_when_its_condition_holds() {
        let mut fake = Fake::exec(Ok(ExecOutcome::Exited { code: 0 }));
        let attempt = triggered(
            &rule(CONDITIONAL),
            &mut FixedFacts::new(29, PowerSource::Ac),
            &mut fake,
        )
        .unwrap();
        assert!(matches!(attempt, Attempt::Ran(record) if record.result == RunResult::Success));
        assert_eq!(fake.executed.len(), 1);
        assert_eq!(fake.recorded.len(), 1);
    }

    #[test]
    fn a_triggered_rule_is_skipped_without_a_trace_when_its_condition_does_not_hold() {
        let mut fake = Fake::default();
        let attempt = triggered(
            &rule(CONDITIONAL),
            &mut FixedFacts::new(200, PowerSource::Ac),
            &mut fake,
        )
        .unwrap();
        let Attempt::Skipped(evaluation) = attempt else {
            panic!("expected a skip")
        };
        assert_eq!(
            evaluation.failing(),
            "disk-free of `/home/nap` is 200.0GiB, wanted below 30GiB"
        );
        assert!(fake.executed.is_empty() && fake.recorded.is_empty());
    }

    #[test]
    fn a_condition_that_cannot_be_evaluated_is_recorded_as_an_error() {
        let mut fake = Fake::default();
        let mut facts = FixedFacts::default();
        let attempt = triggered(&rule(CONDITIONAL), &mut facts, &mut fake).unwrap();
        let Attempt::Ran(record) = attempt else {
            panic!("expected a recorded error")
        };
        assert_eq!(
            record.result,
            RunResult::Error {
                message: "cannot evaluate `when`: cannot read `disk-free` of `/home/nap`: No such file or directory"
                    .into()
            }
        );
        assert!(fake.executed.is_empty());
        assert_eq!(fake.recorded, [record]);
    }

    #[test]
    fn asking_for_a_rule_by_hand_ignores_its_condition() {
        let mut fake = Fake::exec(Ok(ExecOutcome::Exited { code: 0 }));
        let record = run(&rule(CONDITIONAL), &mut fake).unwrap();
        assert_eq!(record.result, RunResult::Success);
        assert_eq!(fake.executed.len(), 1);
    }

    #[test]
    fn a_dry_run_plans_the_command_and_does_nothing() {
        let mut dry = DryRun::new();
        let record = run(&rule(EXEC), &mut dry).unwrap();
        assert_eq!(record.result, RunResult::DryRun);
        let [Planned::Exec(command)] = dry.planned() else {
            panic!("expected one planned command")
        };
        assert_eq!(command.program, "/home/nap/bin/tool");
        assert_eq!(command.timeout, Some(Duration::from_secs(1800)));
    }

    #[test]
    fn a_dry_run_plans_the_notification_and_shows_nothing() {
        let mut dry = DryRun::new();
        let record = run(&rule(r#"action = { notify = "hi" }"#), &mut dry).unwrap();
        assert_eq!(record.result, RunResult::DryRun);
        assert_eq!(
            dry.planned(),
            [Planned::Notify(Notification {
                title: "tidy".into(),
                body: "hi".into()
            })]
        );
    }

    const FOR_EACH: &str = r#"for-each = {
        dir = { under = "~/code", containing = "Cargo.toml" },
        measure = "target",
        where = { size = { above = "1GiB" } },
        first = "largest",
        until = { disk-free = { above = "50GiB" } },
    }
    action = { exec = ["cargo", "clean"], timeout = "10m", env = { CARGO_TERM_COLOR = "never" } }"#;

    fn projects() -> FixedItems {
        FixedItems::projects(&[
            ("small", 1, 30),
            ("big", 9, 30),
            ("medium", 4, 30),
            ("large", 6, 30),
        ])
    }

    /// Free space that grows with every look, the way it does as projects
    /// are cleaned.
    struct Freeing {
        gib: Vec<u64>,
        looks: usize,
    }

    impl Facts for Freeing {
        fn disk_free(&mut self, _path: &Path) -> Result<crate::manifest::Bytes, FactError> {
            let gib = self
                .gib
                .get(self.looks)
                .or(self.gib.last())
                .copied()
                .unwrap_or(0);
            self.looks += 1;
            Ok(crate::manifest::Bytes::new(gib << 30))
        }

        fn power(&mut self) -> Result<PowerSource, FactError> {
            Ok(PowerSource::Ac)
        }
    }

    fn succeed(times: usize) -> Fake {
        Fake {
            exec_queue: vec![ExecOutcome::Exited { code: 0 }; times].into(),
            ..Fake::default()
        }
    }

    fn ran_in(fake: &Fake) -> Vec<&str> {
        fake.executed
            .iter()
            .map(|command| command.cwd.as_deref().unwrap().to_str().unwrap())
            .collect()
    }

    #[test]
    fn for_each_runs_the_action_in_each_item_in_order() {
        let mut fake = succeed(3);
        let mut facts = Freeing {
            gib: vec![10],
            looks: 0,
        };
        let record = run_with(&rule(FOR_EACH), &mut facts, &mut projects(), &mut fake).unwrap();

        // `small` is not above 1GiB; the rest go largest first.
        assert_eq!(
            ran_in(&fake),
            [
                "/home/nap/code/big",
                "/home/nap/code/large",
                "/home/nap/code/medium"
            ]
        );
        let first = &fake.executed[0];
        assert_eq!(
            (first.program.to_str(), first.args.len()),
            (Some("cargo"), 1)
        );
        assert_eq!(first.timeout, Some(Duration::from_secs(600)));
        assert_eq!(
            first.env.get("NAP_ITEM").map(String::as_str),
            Some("/home/nap/code/big")
        );
        assert_eq!(
            first.env.get("CARGO_TERM_COLOR").map(String::as_str),
            Some("never")
        );

        assert_eq!(record.result, RunResult::Success);
        let items = record.items.as_ref().unwrap();
        let paths: Vec<&str> = items.iter().map(|item| item.path.as_str()).collect();
        assert_eq!(paths, ran_in(&fake));
        assert!(items.iter().all(|item| item.result == RunResult::Success));
        assert_eq!(fake.recorded, [record]);
    }

    #[test]
    fn for_each_stops_once_until_holds() {
        // 10GiB free at first, 30 after the first item, 60 after the second.
        let mut fake = succeed(3);
        let mut facts = Freeing {
            gib: vec![10, 30, 60],
            looks: 0,
        };
        let record = run_with(&rule(FOR_EACH), &mut facts, &mut projects(), &mut fake).unwrap();
        assert_eq!(
            ran_in(&fake),
            ["/home/nap/code/big", "/home/nap/code/large"]
        );
        assert_eq!(record.result, RunResult::Success);
        assert_eq!(record.items.unwrap().len(), 2);
    }

    #[test]
    fn for_each_does_nothing_when_until_already_holds() {
        let mut fake = Fake::default();
        let mut facts = Freeing {
            gib: vec![80],
            looks: 0,
        };
        let record = run_with(&rule(FOR_EACH), &mut facts, &mut projects(), &mut fake).unwrap();
        assert!(fake.executed.is_empty());
        assert_eq!(
            (record.result.clone(), record.items.clone()),
            (RunResult::Success, Some(vec![]))
        );
        // Still a record: the rule looked.
        assert_eq!(fake.recorded, [record]);
    }

    #[test]
    fn for_each_with_no_matching_items_is_a_recorded_success() {
        let mut fake = Fake::default();
        let mut items = FixedItems::projects(&[("tiny", 0, 30)]);
        let record = run_with(
            &rule(FOR_EACH),
            &mut Freeing {
                gib: vec![10],
                looks: 0,
            },
            &mut items,
            &mut fake,
        )
        .unwrap();
        assert_eq!(
            (record.result, record.items),
            (RunResult::Success, Some(vec![]))
        );
    }

    #[test]
    fn a_failing_item_does_not_stop_the_others_but_fails_the_run() {
        let outcomes = vec![
            ExecOutcome::Exited { code: 101 },
            ExecOutcome::Exited { code: 0 },
            ExecOutcome::TimedOut,
        ];
        let mut fake = Fake {
            exec_queue: outcomes.into(),
            ..Fake::default()
        };
        let record = run_with(
            &rule(FOR_EACH),
            &mut Freeing {
                gib: vec![10],
                looks: 0,
            },
            &mut projects(),
            &mut fake,
        )
        .unwrap();

        assert_eq!(fake.executed.len(), 3);
        assert_eq!(record.result, RunResult::ItemsFailed { failed: 2 });
        let results: Vec<&RunResult> = record
            .items
            .as_ref()
            .unwrap()
            .iter()
            .map(|item| &item.result)
            .collect();
        assert_eq!(
            results,
            [
                &RunResult::Failed { exit_code: 101 },
                &RunResult::Success,
                &RunResult::TimedOut {
                    timeout: Duration::from_secs(600)
                }
            ]
        );
    }

    #[test]
    fn an_interrupt_ends_the_loop() {
        let outcomes = vec![ExecOutcome::Exited { code: 0 }, ExecOutcome::Interrupted];
        let mut fake = Fake {
            exec_queue: outcomes.into(),
            ..Fake::default()
        };
        let record = run_with(
            &rule(FOR_EACH),
            &mut Freeing {
                gib: vec![10],
                looks: 0,
            },
            &mut projects(),
            &mut fake,
        )
        .unwrap();
        assert_eq!(fake.executed.len(), 2);
        assert_eq!(record.result, RunResult::Interrupted);
        assert_eq!(record.items.unwrap().len(), 2);
    }

    #[test]
    fn a_source_that_cannot_be_searched_is_a_recorded_error() {
        let mut fake = Fake::default();
        let gone = FOR_EACH.replace("~/code", "~/gone");
        let record = run_with(
            &rule(&gone),
            &mut Freeing {
                gib: vec![10],
                looks: 0,
            },
            &mut projects(),
            &mut fake,
        )
        .unwrap();
        assert_eq!(
            record.result,
            RunResult::Error {
                message: "cannot search `/home/nap/gone`: No such file or directory".into()
            }
        );
        assert!(fake.executed.is_empty());
        assert_eq!(fake.recorded.len(), 1);
    }

    #[test]
    fn an_until_that_cannot_be_evaluated_stops_the_loop_with_an_error() {
        let mut fake = Fake::default();
        // `FixedFacts` knows nothing about `/home/nap`'s free space.
        let record = run_with(
            &rule(FOR_EACH),
            &mut FixedFacts::default(),
            &mut projects(),
            &mut fake,
        )
        .unwrap();
        assert_eq!(
            record.result,
            RunResult::Error {
                message: "cannot evaluate `until`: cannot read `disk-free` of `/home/nap`: No such file or directory"
                    .into()
            }
        );
        assert!(fake.executed.is_empty());
    }

    #[test]
    fn a_dry_run_plans_every_selected_item_and_runs_nothing() {
        let mut dry = DryRun::new();
        let record = run_with(
            &rule(FOR_EACH),
            &mut Freeing {
                gib: vec![10],
                looks: 0,
            },
            &mut projects(),
            &mut dry,
        )
        .unwrap();
        assert_eq!(record.result, RunResult::DryRun);
        let planned: Vec<&str> = dry
            .planned()
            .iter()
            .map(|planned| match planned {
                Planned::Exec(command) => command.cwd.as_deref().unwrap().to_str().unwrap(),
                Planned::Notify(_) => panic!("unexpected notification"),
            })
            .collect();
        assert_eq!(
            planned,
            [
                "/home/nap/code/big",
                "/home/nap/code/large",
                "/home/nap/code/medium"
            ]
        );
    }

    #[test]
    fn a_rule_without_for_each_records_no_items() {
        let mut fake = Fake::exec(Ok(ExecOutcome::Exited { code: 0 }));
        let record = run(&rule(EXEC), &mut fake).unwrap();
        assert_eq!(record.items, None);
    }

    const CONFIRMED: &str = r#"action = { exec = ["git", "clean", "-fdx"], cwd = "~/scratch", confirm = { within = "2h" } }"#;

    fn triggered_with(
        rule: &Rule,
        items: &mut dyn Items,
        effects: &mut dyn Effects,
    ) -> Result<RunRecord, RunError> {
        let context = RunContext {
            home: Some(Path::new("/home/nap")),
            reason: RunReason::Every,
            clock: &FixedClock,
        };
        let mut facts = FixedFacts::new(10, PowerSource::Ac);
        let attempt = run_triggered(
            rule,
            context,
            &mut Senses {
                facts: &mut facts,
                items,
            },
            effects,
        )?;
        let Attempt::Ran(record) = attempt else {
            panic!("expected a run, got {attempt:?}")
        };
        Ok(record)
    }

    fn answering(answer: Answer) -> Fake {
        Fake {
            answer: Some(answer),
            exec_queue: vec![ExecOutcome::Exited { code: 0 }; 4].into(),
            ..Fake::default()
        }
    }

    #[test]
    fn a_confirmed_rule_asks_and_runs_only_after_a_yes() {
        let mut fake = answering(Answer::Yes);
        let record =
            triggered_with(&rule(CONFIRMED), &mut FixedItems::default(), &mut fake).unwrap();

        let [request] = fake.asked.as_slice() else {
            panic!("expected one request, got {:?}", fake.asked)
        };
        assert_eq!(request.rule.as_str(), "tidy");
        assert_eq!(request.asked_at, FixedClock.now());
        assert_eq!(request.deadline, "2026-11-28T20:22:03Z".parse().unwrap());
        assert_eq!(request.command.argv, ["git", "clean", "-fdx"]);
        assert_eq!(request.command.cwd.as_deref(), Some("/home/nap/scratch"));
        assert_eq!(request.items, None);

        assert_eq!(fake.executed.len(), 1);
        assert_eq!(record.result, RunResult::Success);
        assert_eq!(record.started_at, FixedClock.now());
        assert_eq!(fake.recorded, [record]);
    }

    #[test]
    fn anything_but_a_yes_runs_nothing_and_is_recorded() {
        let cases = [
            (Some(Answer::No), RunResult::Declined),
            (Some(Answer::None), RunResult::Unanswered),
            (Some(Answer::Interrupted), RunResult::Interrupted),
            (
                None,
                RunResult::Error {
                    message: "cannot ask for confirmation: `notify-send` could not show the notification: no display".into(),
                },
            ),
        ];
        for (answer, expected) in cases {
            let mut fake = Fake {
                answer,
                ..Fake::default()
            };
            let record =
                triggered_with(&rule(CONFIRMED), &mut FixedItems::default(), &mut fake).unwrap();
            assert!(fake.executed.is_empty(), "ran after {answer:?}");
            assert_eq!(record.result, expected);
            assert_eq!(record.items, None);
            assert_eq!(fake.recorded, [record]);
        }
    }

    #[test]
    fn nap_run_does_not_ask() {
        let mut fake = Fake::exec(Ok(ExecOutcome::Exited { code: 0 }));
        let record = run(&rule(CONFIRMED), &mut fake).unwrap();
        assert!(fake.asked.is_empty());
        assert_eq!(record.result, RunResult::Success);
    }

    /// A file system where more projects turn up after the first search.
    struct Growing {
        before: FixedItems,
        after: FixedItems,
        searches: usize,
    }

    impl Items for Growing {
        fn find(&mut self, under: &Path, containing: &str) -> Result<Vec<PathBuf>, ItemError> {
            self.searches += 1;
            if self.searches == 1 {
                self.before.find(under, containing)
            } else {
                self.after.find(under, containing)
            }
        }

        fn measure(&mut self, path: &Path) -> Result<Option<Measured>, ItemError> {
            self.after.measure(path)
        }
    }

    #[test]
    fn a_yes_covers_only_the_items_that_were_shown() {
        let confirmed = FOR_EACH.replace(
            r#"timeout = "10m","#,
            r#"timeout = "10m", confirm = { within = "1h" },"#,
        );
        let mut items = Growing {
            before: FixedItems::projects(&[("big", 9, 30), ("medium", 4, 30)]),
            after: projects(),
            searches: 0,
        };
        let mut fake = answering(Answer::Yes);
        let record = triggered_with(&rule(&confirmed), &mut items, &mut fake).unwrap();

        let shown: Vec<&str> = fake.asked[0]
            .items
            .as_ref()
            .unwrap()
            .iter()
            .map(|item| item.path.as_str())
            .collect();
        assert_eq!(shown, ["/home/nap/code/big", "/home/nap/code/medium"]);
        // `large` turned up after the question, so it is not run in.
        assert_eq!(
            ran_in(&fake),
            ["/home/nap/code/big", "/home/nap/code/medium"]
        );
        assert_eq!(record.result, RunResult::Success);
    }

    #[test]
    fn with_no_items_there_is_nothing_to_ask_about() {
        let confirmed = FOR_EACH.replace(
            r#"timeout = "10m","#,
            r#"timeout = "10m", confirm = { within = "1h" },"#,
        );
        let mut fake = Fake::default();
        let record = triggered_with(
            &rule(&confirmed),
            &mut FixedItems::projects(&[("tiny", 0, 30)]),
            &mut fake,
        )
        .unwrap();
        assert!(fake.asked.is_empty());
        assert_eq!(
            (record.result, record.items),
            (RunResult::Success, Some(vec![]))
        );
    }
}
