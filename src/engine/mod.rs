//! Nap's engine: running rules, evaluating conditions and items, deciding
//! when rules are due, and recording runs.
//!
//! [`run_rule`] turns a rule's action into requests against an [`Effects`](effects::Effects)
//! implementation, and that trait is the only way anything in Nap touches the
//! outside world: starting a process, showing a notification, writing the
//! history. [`Live`] performs the requests; [`DryRun`] only notes them down,
//! which is what makes `--dry-run` safe by construction rather than by
//! remembering to check a flag.
//!
//! Reading machine facts and searching the file system only observe, so they
//! are not effects: they reach a run as [`Senses`] and a dry run uses the
//! real ones. [`Planner`] decides when rules are due without reading a clock
//! or starting anything.
//!
//! How processes are started, how notifications reach the desktop, and how
//! facts and items are read are left to traits implemented per platform in
//! the `platform` module.

mod confirm;
mod effects;
mod facts;
mod history;
mod items;
mod run;
mod schedule;

pub use confirm::{Answer, AnswerError, Confirmations, PendingError, PendingStore, Reply, Request};
pub use effects::{
    CommandSpec, DryRun, EffectError, ExecOutcome, Live, Notification, Notifier, Planned,
    ProcessRunner,
};
pub use facts::{Check, CheckKind, Evaluation, FactError, Facts, evaluate};
pub use history::{HistoryStore, JsonlHistory, RunReason, RunRecord, RunResult};
pub use items::{ItemError, Items, Measured, Selection, select};
pub use run::{
    Attempt, Clock, RunContext, RunError, Senses, SystemClock, resolve_command, run_rule,
    run_triggered,
};
pub use schedule::{Next, Planner};

/// For the command line's tests, which format these directly.
#[cfg(test)]
pub use history::ItemRecord;
#[cfg(test)]
pub use items::Candidate;
