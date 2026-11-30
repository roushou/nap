//! `nap confirm`: say yes to a rule that is waiting for an answer.

use std::process::ExitCode;

use crate::engine::Reply;
use crate::files::Files;

/// Lets the waiting run of `rule` go ahead.
pub fn execute(files: &Files, rule: &str) -> anyhow::Result<ExitCode> {
    super::answer(files, rule, Reply::Yes)
}
