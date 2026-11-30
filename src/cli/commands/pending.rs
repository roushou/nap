//! `nap pending`: show what rules are waiting for an answer.

use std::process::ExitCode;

use jiff::tz::TimeZone;

use crate::cli::output;
use crate::engine::{Clock, PendingStore, Request, SystemClock};
use crate::files::Files;

/// Shows the requests for confirmation that can still be answered.
pub fn execute(files: &Files, json: bool) -> anyhow::Result<ExitCode> {
    let store = PendingStore::new(files.pending()?);
    let pending = store.list()?;
    for path in &pending.unreadable {
        eprintln!(
            "warning: skipped `{}`, which is not a request Nap can read",
            path.display()
        );
    }
    let now = SystemClock.now();
    // An answered request is about to be picked up, and an expired one can
    // no longer be answered.
    let open: Vec<&Request> = pending
        .requests
        .iter()
        .filter(|request| request.answer.is_none() && now < request.deadline)
        .collect();
    if json {
        super::print(&output::json::pending(now, &open))?;
    } else {
        super::print(&output::pending(&open, now, &TimeZone::system()))?;
    }
    Ok(ExitCode::SUCCESS)
}
