//! One module per `nap` subcommand. Each puts the lower layers together for
//! one job and returns the exit code; `main` only picks which.

pub mod check;
pub mod confirm;
pub mod daemon;
pub mod history;
pub mod next;
pub mod pending;
pub mod run;
pub mod schema;
pub mod service;
pub mod skip;

use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;

use anyhow::{Context, bail};
use jiff::tz::TimeZone;

use crate::cli::output;
use crate::engine::{
    AnswerError, Clock, HistoryStore, JsonlHistory, PendingStore, Reply, RunRecord, SystemClock,
};
use crate::env::Env;
use crate::files::Files;
use crate::manifest::{ConfigDiagnostic, LoadError, LoadedConfig, RuleName};

/// Loads the config, or reports why it is invalid and gives the exit code to
/// stop with. With `json`, the report is JSON on stdout.
fn load(files: &Files, env: &Env, json: bool) -> anyhow::Result<Result<LoadedConfig, ExitCode>> {
    let path = files.config()?;
    match crate::manifest::load_file(&path) {
        Ok(loaded) => Ok(Ok(loaded)),
        Err(LoadError::Invalid(errors)) => {
            Ok(Err(fail(env, json, errors.file(), errors.diagnostics())?))
        }
        Err(error @ LoadError::Read { .. }) => Err(error.into()),
    }
}

/// Reports config problems and returns the failing exit code: for people on
/// stderr, or with `json` as one JSON document on stdout.
fn fail(
    env: &Env,
    json: bool,
    file: &str,
    diagnostics: &[ConfigDiagnostic],
) -> anyhow::Result<ExitCode> {
    if json {
        print(&output::json::invalid(file, diagnostics))?;
        return Ok(ExitCode::FAILURE);
    }
    let color = io::stderr().is_terminal() && !env.no_color();
    let count = diagnostics.len();
    let noun = if count == 1 { "error" } else { "errors" };
    eprint!("{}", output::diagnostics::render(diagnostics, color));
    eprintln!("error: `{file}` has {count} {noun}");
    Ok(ExitCode::FAILURE)
}

/// Reads the history, warning on stderr about lines that are not valid
/// history.
fn read_history(files: &Files) -> anyhow::Result<Vec<RunRecord>> {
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
    Ok(history.records)
}

/// Answers the request `rule` has waiting, for `nap confirm` and `nap skip`.
fn answer(files: &Files, rule: &str, reply: Reply) -> anyhow::Result<ExitCode> {
    let Ok(name) = rule.parse::<RuleName>() else {
        bail!("rule `{rule}` is not waiting for an answer: no rule can have that name");
    };
    let store = PendingStore::new(files.pending()?);
    let time = |at: jiff::Timestamp| {
        at.to_zoned(TimeZone::system())
            .strftime("%H:%M")
            .to_string()
    };
    match store.answer(&name, reply, SystemClock.now()) {
        Ok(_) => {
            let what = match reply {
                Reply::Yes => "confirmed: it runs now",
                Reply::No => "skipped: it does not run this time",
            };
            print(&format!("rule `{name}` {what}\n"))?;
            Ok(ExitCode::SUCCESS)
        }
        Err(AnswerError::NotWaiting(_)) => {
            bail!("rule `{name}` is not waiting for an answer; `nap pending` shows those that are")
        }
        Err(AnswerError::Expired(request)) => bail!(
            "the request from rule `{name}` expired at {} and the rule did not run",
            time(request.deadline)
        ),
        Err(AnswerError::Answered(_)) => {
            bail!("the request from rule `{name}` has already been answered")
        }
        Err(error @ AnswerError::Store(_)) => Err(error.into()),
    }
}

/// Writes to stdout, treating a closed pipe (`nap history | head`) as
/// success.
fn print(text: &str) -> anyhow::Result<()> {
    match io::stdout().lock().write_all(text.as_bytes()) {
        Err(error) if error.kind() != io::ErrorKind::BrokenPipe => {
            Err(error).context("cannot write to standard output")
        }
        _ => Ok(()),
    }
}
