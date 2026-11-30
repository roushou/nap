//! `nap skip`: say no to a rule that is waiting for an answer.

use std::process::ExitCode;

use crate::engine::Reply;
use crate::files::Files;

/// Stops the waiting run of `rule`; it is recorded as declined.
pub fn execute(files: &Files, rule: &str) -> anyhow::Result<ExitCode> {
    super::answer(files, rule, Reply::No)
}
