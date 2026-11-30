//! `nap run`: run one rule now, whatever its trigger, or show what it would
//! do.

use std::process::ExitCode;

use anyhow::{Context, bail};

use crate::cli::output;
use crate::engine::{
    Clock, DryRun, JsonlHistory, Live, PendingStore, RunContext, RunError, RunReason, RunRecord,
    Senses, SystemClock, evaluate, resolve_command, run_rule, select,
};
use crate::env::Env;
use crate::files::Files;
use crate::manifest::Action;
use crate::platform::{
    FsItems, Interrupt, PendingConfirmations, SystemFacts, ToolNotifier, UnixProcessRunner,
};

/// Runs one rule now, or shows what it would do.
pub fn execute(
    files: &Files,
    env: &Env,
    name: &str,
    dry_run: bool,
    json: bool,
) -> anyhow::Result<ExitCode> {
    let loaded = match super::load(files, env, json)? {
        Ok(loaded) => loaded,
        Err(code) => return Ok(code),
    };
    let rules = &loaded.config().rules;
    let Some(rule) = rules.iter().find(|rule| rule.name.as_str() == name) else {
        let known: Vec<String> = rules
            .iter()
            .map(|rule| format!("`{}`", rule.name))
            .collect();
        match known.as_slice() {
            [] => bail!("no rule named `{name}`: `{}` has no rules", loaded.file()),
            known => bail!(
                "no rule named `{name}` in `{}`; its rules are {}",
                loaded.file(),
                known.join(", ")
            ),
        }
    };
    let context = RunContext {
        home: env.home(),
        reason: RunReason::Manual,
        clock: &SystemClock,
    };

    let home = env.home();
    if dry_run {
        let confirm = match &rule.action {
            Action::Exec(exec) => exec.confirm.map(|confirm| confirm.within.get()),
            Action::Notify(_) => None,
        };
        // Reading facts and looking at the file system change nothing, so a
        // dry run uses the real ones.
        let mut facts = SystemFacts::system();
        let condition = rule
            .when
            .as_ref()
            .map(|when| evaluate(when, home, &mut facts));

        if let (Some(for_each), Action::Exec(exec)) = (&rule.for_each, &rule.action) {
            // Only looking: no effects of any kind are constructed here.
            let command = resolve_command(exec, home).with_context(|| format!("rule `{name}`"))?;
            let selection = select(for_each, home, SystemClock.now(), &mut FsItems);
            let until = for_each
                .until
                .as_ref()
                .map(|until| evaluate(until, home, &mut facts));
            let report = if json {
                output::json::dry_run_for_each(
                    name,
                    &command,
                    &selection,
                    until.as_ref(),
                    confirm,
                    condition.as_ref(),
                )
            } else {
                output::dry_run_for_each(
                    rule,
                    for_each,
                    &command,
                    &selection,
                    until.as_ref(),
                    confirm,
                    condition.as_ref(),
                )
            };
            super::print(&report)?;
            return Ok(ExitCode::SUCCESS);
        }

        // `DryRun` has nothing to act with: no process runner, no notifier,
        // no history. That, not this branch, is what keeps a dry run dry.
        let mut effects = DryRun::new();
        let mut senses = Senses {
            facts: &mut facts,
            items: &mut FsItems,
        };
        run_rule(rule, context, &mut senses, &mut effects)?;
        let report = if json {
            output::json::dry_run(name, effects.planned(), confirm, condition.as_ref())
        } else {
            output::dry_run(name, effects.planned(), confirm, condition.as_ref())
        };
        super::print(&report)?;
        return Ok(ExitCode::SUCCESS);
    }

    let interrupt = Interrupt::on_signals().context("cannot listen for signals")?;
    let mut effects = Live {
        processes: UnixProcessRunner::new(interrupt.clone()),
        notifier: ToolNotifier::system(),
        history: JsonlHistory::new(files.history()?),
        // `nap run` is a person asking, so it never asks for confirmation.
        confirmations: PendingConfirmations::new(PendingStore::new(files.pending()?), interrupt),
    };
    let mut senses = Senses {
        facts: &mut SystemFacts::system(),
        items: &mut FsItems,
    };
    let record = match run_rule(rule, context, &mut senses, &mut effects) {
        Ok(record) => record,
        Err(RunError::NotRecorded { record, source }) => {
            eprint!("{}{}", output::item_lines(&record), summary_line(&record));
            eprintln!("error: the run was not recorded: {}", source.chain());
            return Ok(ExitCode::FAILURE);
        }
        Err(error) => return Err(error.into()),
    };
    eprint!("{}{}", output::item_lines(&record), summary_line(&record));
    Ok(if record.result.is_success() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn summary_line(record: &RunRecord) -> String {
    format!("{}\n", output::run_summary(record))
}
