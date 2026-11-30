//! The single interface through which Nap changes anything.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

use super::confirm::{Answer, Confirmations, PendingError, Request};
use super::history::{HistoryError, HistoryStore, RunRecord};

/// Everything Nap can do to the outside world.
///
/// Code that runs rules only ever holds a `&mut dyn Effects`, so what a run
/// can do is decided by which implementation it is handed: [`Live`] acts,
/// [`DryRun`] does not.
pub trait Effects {
    /// Runs a command to completion.
    fn exec(&mut self, command: &CommandSpec) -> Result<ExecOutcome, EffectError>;

    /// Shows a desktop notification.
    fn notify(&mut self, notification: &Notification) -> Result<NotifyOutcome, EffectError>;

    /// Adds a finished run to the history.
    fn record(&mut self, record: &RunRecord) -> Result<(), EffectError>;

    /// Asks a person whether to go ahead, tells them so, and waits for the
    /// answer.
    fn confirm(&mut self, request: &Request) -> Result<Answer, EffectError>;
}

/// A command ready to run: everything from an `exec` action with `~` already
/// expanded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    /// The program: a name to look up on `PATH`, or a path.
    pub program: OsString,
    /// The arguments after the program.
    pub args: Vec<OsString>,
    /// Directory to run in; the caller's own if `None`.
    pub cwd: Option<PathBuf>,
    /// Variables to set on top of the inherited environment.
    pub env: BTreeMap<String, String>,
    /// Stop the command if it runs longer than this.
    pub timeout: Option<Duration>,
}

/// How a command ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecOutcome {
    /// It exited on its own with this exit code.
    Exited {
        /// The exit code; zero means success.
        code: i32,
    },
    /// It was killed by a signal that Nap did not send.
    Signaled {
        /// The signal number.
        signal: i32,
    },
    /// It ran past its timeout and Nap stopped it.
    TimedOut,
    /// Nap itself was asked to stop (Ctrl-C, `SIGTERM`) and stopped it.
    Interrupted,
    /// It was not run, because this is a dry run.
    NotRun,
}

/// A desktop notification ready to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    /// The heading.
    pub title: String,
    /// The text.
    pub body: String,
}

/// What became of a notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotifyOutcome {
    /// It was handed to the desktop.
    Shown,
    /// It was not shown, because this is a dry run.
    NotShown,
}

/// An effect that could not be carried out.
#[derive(Debug, thiserror::Error)]
pub enum EffectError {
    /// The program could not be started at all.
    #[error("cannot start `{program}`")]
    Spawn {
        /// The program as it was asked for.
        program: String,
        /// Why the operating system refused.
        #[source]
        source: std::io::Error,
    },
    /// The program started, but Nap lost track of it.
    #[error("cannot wait for `{program}` to finish")]
    Wait {
        /// The program as it was asked for.
        program: String,
        /// What went wrong.
        #[source]
        source: std::io::Error,
    },
    /// The tool that shows notifications could not be run.
    #[error("cannot run `{tool}` to show the notification")]
    NotifierUnavailable {
        /// The tool Nap tried to run.
        tool: String,
        /// Why it could not be run.
        #[source]
        source: std::io::Error,
    },
    /// The tool that shows notifications ran and reported a failure.
    #[error("`{tool}` could not show the notification: {detail}")]
    NotifierFailed {
        /// The tool Nap ran.
        tool: String,
        /// What the tool said, or how it exited.
        detail: String,
    },
    /// The run could not be written to the history.
    #[error(transparent)]
    History(#[from] HistoryError),
    /// A request for confirmation could not be written or read.
    #[error(transparent)]
    Pending(#[from] PendingError),
}

impl EffectError {
    /// The error and everything that caused it, on one line.
    pub fn chain(&self) -> String {
        let mut text = self.to_string();
        let mut source = std::error::Error::source(self);
        while let Some(cause) = source {
            text.push_str(": ");
            text.push_str(&cause.to_string());
            source = cause.source();
        }
        text
    }
}

/// Starts processes. Implemented per platform.
pub trait ProcessRunner {
    /// Runs `command` to completion, enforcing its timeout.
    fn run(&mut self, command: &CommandSpec) -> Result<ExecOutcome, EffectError>;
}

/// Shows desktop notifications. Implemented per platform.
pub trait Notifier {
    /// Hands `notification` to the desktop.
    fn notify(&mut self, notification: &Notification) -> Result<(), EffectError>;
}

impl<T: Notifier + ?Sized> Notifier for Box<T> {
    fn notify(&mut self, notification: &Notification) -> Result<(), EffectError> {
        (**self).notify(notification)
    }
}

/// The effects that really happen.
#[derive(Debug)]
pub struct Live<P, N, H, C> {
    /// Starts processes.
    pub processes: P,
    /// Shows notifications.
    pub notifier: N,
    /// Stores the run history.
    pub history: H,
    /// Asks for confirmation.
    pub confirmations: C,
}

impl<P, N, H, C> Effects for Live<P, N, H, C>
where
    P: ProcessRunner,
    N: Notifier,
    H: HistoryStore,
    C: Confirmations,
{
    fn exec(&mut self, command: &CommandSpec) -> Result<ExecOutcome, EffectError> {
        self.processes.run(command)
    }

    fn notify(&mut self, notification: &Notification) -> Result<NotifyOutcome, EffectError> {
        self.notifier.notify(notification)?;
        Ok(NotifyOutcome::Shown)
    }

    fn record(&mut self, record: &RunRecord) -> Result<(), EffectError> {
        Ok(self.history.append(record)?)
    }

    fn confirm(&mut self, request: &Request) -> Result<Answer, EffectError> {
        // Posted before it is announced, so that it can be answered as soon
        // as the person reads about it.
        self.confirmations.post(request)?;
        if let Err(error) = self.notifier.notify(&request.notification()) {
            // A request nobody hears of would only ever expire.
            self.confirmations.withdraw(request);
            return Err(error);
        }
        Ok(self.confirmations.wait(request)?)
    }
}

/// The effects of a dry run: nothing happens, and what would have happened is
/// kept for reporting.
///
/// It holds no process runner, notifier or history store, so there is nothing
/// it could act with even by mistake.
#[derive(Debug, Default)]
pub struct DryRun {
    planned: Vec<Planned>,
}

/// Something a dry run would have done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Planned {
    /// This command would have been run.
    Exec(CommandSpec),
    /// This notification would have been shown.
    Notify(Notification),
}

impl DryRun {
    /// A dry run that has planned nothing yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// What would have been done, in order.
    pub fn planned(&self) -> &[Planned] {
        &self.planned
    }
}

impl Effects for DryRun {
    fn exec(&mut self, command: &CommandSpec) -> Result<ExecOutcome, EffectError> {
        self.planned.push(Planned::Exec(command.clone()));
        Ok(ExecOutcome::NotRun)
    }

    fn notify(&mut self, notification: &Notification) -> Result<NotifyOutcome, EffectError> {
        self.planned.push(Planned::Notify(notification.clone()));
        Ok(NotifyOutcome::NotShown)
    }

    fn record(&mut self, _record: &RunRecord) -> Result<(), EffectError> {
        // Writing the history is a side effect too.
        Ok(())
    }

    fn confirm(&mut self, _request: &Request) -> Result<Answer, EffectError> {
        // Asking is a side effect too. A dry run plans what a yes would do.
        Ok(Answer::Yes)
    }
}
