//! Deciding when rules are due.
//!
//! Nothing here reads a clock, sleeps or starts anything. A [`Planner`] is
//! told what time it is and what has happened, and answers which rules to
//! start now and when to ask again. The scheduler process is a loop around
//! it; tests drive it with made-up times.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use jiff::Timestamp;
use jiff::tz::TimeZone;

use super::history::{RunReason, RunRecord};
use crate::manifest::{Rule, RuleName, TimeOfDay, Trigger};

/// Keeps track of when each rule last fired, which rules are running, and
/// which watched paths have changed.
#[derive(Debug, Clone)]
pub struct Planner {
    /// When each rule last started, or last would have started had it not
    /// still been running.
    anchors: BTreeMap<RuleName, Timestamp>,
    running: BTreeSet<RuleName>,
    /// The latest change seen under each `watch` rule's paths.
    changed: BTreeMap<RuleName, Timestamp>,
    /// Until when changes under a `watch` rule's paths are ignored, because
    /// the rule's own run has only just ended.
    settling_until: BTreeMap<RuleName, Timestamp>,
    login_pending: bool,
}

/// What a [`Planner`] wants done right now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Poll {
    /// Rules to start, in config order. The planner already counts them as
    /// running.
    pub start: Vec<Start>,
    /// Rules that came due while their previous run was still going. They
    /// are not started; their next turn is counted from now.
    pub skipped: Vec<RuleName>,
    /// When something will next be due, if anything is known to be. Ask
    /// again no later than this; asking earlier is always fine.
    pub wake_at: Option<Timestamp>,
}

/// A rule to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Start {
    /// The rule's position in the slice given to [`Planner::poll`].
    pub index: usize,
    /// Why it is due.
    pub reason: RunReason,
}

/// When a rule will next be due, as [`Planner::next`] sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    /// Due already: a running scheduler starts it at its next poll.
    Now,
    /// Due at this time.
    At(Timestamp),
    /// When something changes under its watched paths.
    OnChange,
    /// When the scheduler starts.
    AtLogin,
    /// Never by itself: only `nap run` starts it.
    Manual,
    /// No time can be worked out; only at the edge of representable time.
    Unknown,
}

enum Due {
    Now,
    At(Timestamp),
    Never,
}

impl Planner {
    /// How long a watched path must stay quiet before its rule runs, and how
    /// long after a run changes are still taken to be the run's own.
    pub const QUIET_PERIOD: Duration = Duration::from_secs(2);

    /// A planner for a scheduler that is just starting: `login` rules are
    /// due at the first poll.
    pub fn new() -> Self {
        Self {
            anchors: BTreeMap::new(),
            running: BTreeSet::new(),
            changed: BTreeMap::new(),
            settling_until: BTreeMap::new(),
            login_pending: true,
        }
    }

    /// Learns from the history when rules last started, whoever started
    /// them. Never moves a rule's last start backwards.
    pub fn observe(&mut self, records: &[RunRecord]) {
        for record in records {
            self.anchor(&record.rule, record.started_at);
        }
    }

    /// Notes that something changed under a `watch` rule's paths.
    ///
    /// Ignored while the rule is running and for [`Planner::QUIET_PERIOD`]
    /// after: those changes are most likely the rule's own doing, and
    /// reacting to them would make a rule that writes where it watches run
    /// forever.
    pub fn path_changed(&mut self, rule: &RuleName, now: Timestamp) {
        let settling = self
            .settling_until
            .get(rule)
            .is_some_and(|until| now < *until);
        if !self.running.contains(rule) && !settling {
            self.changed.insert(rule.clone(), now);
        }
    }

    /// Notes that a rule's run has ended.
    pub fn finished(&mut self, rule: &RuleName, now: Timestamp) {
        self.running.remove(rule);
        if let Ok(until) = now.checked_add(Self::QUIET_PERIOD) {
            self.settling_until.insert(rule.clone(), until);
        }
    }

    /// Whether any rule is running.
    pub fn is_idle(&self) -> bool {
        self.running.is_empty()
    }

    /// Decides what is due at `now`. `zone` is the time zone that `at`
    /// triggers are written in.
    pub fn poll(&mut self, rules: &[Rule], now: Timestamp, zone: &TimeZone) -> Poll {
        let mut poll = Poll::default();
        for (index, rule) in rules.iter().enumerate() {
            let name = &rule.name;
            let reason = match rule.trigger {
                Trigger::Every(_) => RunReason::Every,
                Trigger::At(_) => RunReason::At,
                Trigger::Watch(_) => RunReason::Watch,
                Trigger::Login => RunReason::Login,
                Trigger::Manual => continue,
            };
            match self.due(rule, now, zone) {
                Due::Now if self.running.contains(name) => {
                    // The firing is dropped, not queued: count the next one
                    // from now.
                    self.anchors.insert(name.clone(), now);
                    if matches!(reason, RunReason::Every | RunReason::At) {
                        poll.skipped.push(name.clone());
                    }
                }
                Due::Now => {
                    self.anchors.insert(name.clone(), now);
                    self.changed.remove(name);
                    self.running.insert(name.clone());
                    poll.start.push(Start { index, reason });
                }
                Due::At(_) | Due::Never => {}
            }
            // Whatever just happened, when is this rule due next?
            if let Due::At(next) = self.due(rule, now, zone) {
                poll.wake_at = Some(poll.wake_at.map_or(next, |wake_at| wake_at.min(next)));
            }
        }
        self.login_pending = false;
        poll
    }

    /// When `rule` will next be due after `now`, from what the planner
    /// knows. Changes nothing: unlike [`Planner::poll`], asking does not
    /// count as the rule starting.
    pub fn next(&self, rule: &Rule, now: Timestamp, zone: &TimeZone) -> Next {
        match &rule.trigger {
            Trigger::Login => Next::AtLogin,
            Trigger::Manual => Next::Manual,
            Trigger::Watch(_) if !self.changed.contains_key(&rule.name) => Next::OnChange,
            Trigger::Every(_) | Trigger::At(_) | Trigger::Watch(_) => {
                match self.due(rule, now, zone) {
                    Due::Now => Next::Now,
                    Due::At(at) => Next::At(at),
                    Due::Never => Next::Unknown,
                }
            }
        }
    }

    fn due(&self, rule: &Rule, now: Timestamp, zone: &TimeZone) -> Due {
        let anchor = self.anchors.get(&rule.name).copied();
        match &rule.trigger {
            Trigger::Every(interval) => due_every(interval.get(), anchor, now),
            Trigger::At(time) => due_at(*time, anchor, now, zone),
            Trigger::Watch(_) => match self.changed.get(&rule.name) {
                None => Due::Never,
                Some(changed) => match changed.checked_add(Self::QUIET_PERIOD) {
                    Ok(quiet) if quiet > now => Due::At(quiet),
                    _ => Due::Now,
                },
            },
            Trigger::Login if self.login_pending => Due::Now,
            Trigger::Login | Trigger::Manual => Due::Never,
        }
    }

    fn anchor(&mut self, rule: &RuleName, at: Timestamp) {
        let anchor = self.anchors.entry(rule.clone()).or_insert(at);
        *anchor = (*anchor).max(at);
    }
}

impl Default for Planner {
    fn default() -> Self {
        Self::new()
    }
}

/// An `every` rule is due once its interval has passed since it last
/// started. One that never ran is due at once.
fn due_every(interval: Duration, last_start: Option<Timestamp>, now: Timestamp) -> Due {
    let Some(last_start) = last_start else {
        return Due::Now;
    };
    // A last start in the future means the clock was set back. Waiting for
    // the clock to catch up could take arbitrarily long, so run and start
    // counting afresh.
    if last_start > now {
        return Due::Now;
    }
    match last_start.checked_add(interval) {
        Ok(next) if next > now => Due::At(next),
        _ => Due::Now,
    }
}

/// An `at` rule is due once the latest occurrence of its time of day is
/// later than its last start. One that never ran is due at once.
fn due_at(time: TimeOfDay, last_start: Option<Timestamp>, now: Timestamp, zone: &TimeZone) -> Due {
    let Some(last_start) = last_start else {
        return Due::Now;
    };
    if last_start > now {
        return Due::Now;
    }
    match latest_occurrence(time, now, zone) {
        Some(latest) if latest > last_start => Due::Now,
        // Either it already ran for the latest occurrence, or (if the
        // calendar arithmetic failed at the edge of representable time)
        // there is nothing sensible to schedule.
        _ => next_occurrence(time, now, zone).map_or(Due::Never, Due::At),
    }
}

/// The last moment at or before `now` when the local time in `zone` was
/// `time`.
fn latest_occurrence(time: TimeOfDay, now: Timestamp, zone: &TimeZone) -> Option<Timestamp> {
    let today = now.to_zoned(zone.clone()).date();
    let candidates = [Some(today), today.yesterday().ok()];
    candidates
        .into_iter()
        .flatten()
        .filter_map(|date| occurrence(date, time, zone))
        .find(|at| *at <= now)
}

/// The first moment after `now` when the local time in `zone` is `time`.
fn next_occurrence(time: TimeOfDay, now: Timestamp, zone: &TimeZone) -> Option<Timestamp> {
    let today = now.to_zoned(zone.clone()).date();
    let candidates = [Some(today), today.tomorrow().ok()];
    candidates
        .into_iter()
        .flatten()
        .filter_map(|date| occurrence(date, time, zone))
        .find(|at| *at > now)
}

/// `time` on `date` in `zone`. A time that a daylight-saving change skips
/// is taken as late as the clocks moved (02:30 becomes 03:30); one that
/// happens twice resolves to the first.
fn occurrence(date: jiff::civil::Date, time: TimeOfDay, zone: &TimeZone) -> Option<Timestamp> {
    let local = date.at(time.hour().cast_signed(), time.minute().cast_signed(), 0, 0);
    Some(local.to_zoned(zone.clone()).ok()?.timestamp())
}

#[cfg(test)]
mod tests {
    use jiff::tz;

    use super::*;
    use crate::engine::history::RunResult;

    fn rules(triggers: &[(&str, &str)]) -> Vec<Rule> {
        let text: String = triggers
            .iter()
            .map(|(name, trigger)| {
                format!("[[rule]]\nname = \"{name}\"\ntrigger = {trigger}\naction = {{ exec = [\"true\"] }}\n")
            })
            .collect();
        crate::manifest::load_str("nap.toml", text)
            .unwrap()
            .into_config()
            .rules
    }

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn name(text: &str) -> RuleName {
        text.parse().unwrap()
    }

    fn utc() -> TimeZone {
        TimeZone::UTC
    }

    fn started(rule: &str, at: Timestamp) -> RunRecord {
        RunRecord {
            rule: name(rule),
            started_at: at,
            duration: Duration::from_secs(1),
            reason: RunReason::Manual,
            result: RunResult::Success,
            items: None,
        }
    }

    /// The names and reasons of the rules a poll starts.
    fn starts<'a>(poll: &Poll, rules: &'a [Rule]) -> Vec<(&'a str, RunReason)> {
        poll.start
            .iter()
            .map(|start| (rules[start.index].name.as_str(), start.reason))
            .collect()
    }

    #[test]
    fn an_interval_rule_that_never_ran_is_due_at_once() {
        let rules = rules(&[("sweep", r#"{ every = "6h" }"#)]);
        let mut planner = Planner::new();
        let poll = planner.poll(&rules, at("2026-11-28T12:00:00Z"), &utc());
        assert_eq!(starts(&poll, &rules), [("sweep", RunReason::Every)]);
        assert_eq!(poll.wake_at, Some(at("2026-11-28T18:00:00Z")));
    }

    #[test]
    fn an_interval_rule_runs_again_one_interval_after_it_last_started() {
        let rules = rules(&[("sweep", r#"{ every = "6h" }"#)]);
        let mut planner = Planner::new();
        planner.poll(&rules, at("2026-11-28T12:00:00Z"), &utc());
        planner.finished(&name("sweep"), at("2026-11-28T12:20:00Z"));

        let early = planner.poll(&rules, at("2026-11-28T17:59:59Z"), &utc());
        assert_eq!(
            early,
            Poll {
                wake_at: Some(at("2026-11-28T18:00:00Z")),
                ..Poll::default()
            }
        );

        let due = planner.poll(&rules, at("2026-11-28T18:00:00Z"), &utc());
        assert_eq!(starts(&due, &rules), [("sweep", RunReason::Every)]);
        assert_eq!(due.wake_at, Some(at("2026-11-29T00:00:00Z")));
    }

    #[test]
    fn the_interval_counts_from_the_last_start_in_the_history_whoever_started_it() {
        let rules = rules(&[("sweep", r#"{ every = "6h" }"#)]);
        let mut planner = Planner::new();
        planner.observe(&[
            started("sweep", at("2026-11-28T09:00:00Z")),
            started("sweep", at("2026-11-28T10:00:00Z")),
            started("other", at("2026-11-28T11:59:00Z")),
            started("sweep", at("2026-11-28T08:00:00Z")),
        ]);
        let poll = planner.poll(&rules, at("2026-11-28T12:00:00Z"), &utc());
        assert_eq!(
            poll,
            Poll {
                wake_at: Some(at("2026-11-28T16:00:00Z")),
                ..Poll::default()
            }
        );
    }

    #[test]
    fn a_long_sleep_means_one_run_not_several() {
        let rules = rules(&[("sweep", r#"{ every = "6h" }"#)]);
        let mut planner = Planner::new();
        planner.observe(&[started("sweep", at("2026-11-25T12:00:00Z"))]);

        // Three days later the machine wakes up.
        let woke = at("2026-11-28T12:00:00Z");
        assert_eq!(
            starts(&planner.poll(&rules, woke, &utc()), &rules),
            [("sweep", RunReason::Every)]
        );
        planner.finished(&name("sweep"), at("2026-11-28T12:01:00Z"));
        let after = planner.poll(&rules, at("2026-11-28T12:02:00Z"), &utc());
        assert_eq!(
            after,
            Poll {
                wake_at: Some(at("2026-11-28T18:00:00Z")),
                ..Poll::default()
            }
        );
    }

    #[test]
    fn a_rule_still_running_when_due_again_is_skipped_not_queued() {
        let rules = rules(&[("slow", r#"{ every = "1h" }"#)]);
        let mut planner = Planner::new();
        planner.poll(&rules, at("2026-11-28T12:00:00Z"), &utc());
        assert!(!planner.is_idle());

        // Still running an hour later: skipped, and counted from now.
        let skipped = planner.poll(&rules, at("2026-11-28T13:00:00Z"), &utc());
        assert_eq!(
            skipped,
            Poll {
                start: vec![],
                skipped: vec![name("slow")],
                wake_at: Some(at("2026-11-28T14:00:00Z"))
            }
        );

        // It finishes; the skipped firing is not made up for.
        planner.finished(&name("slow"), at("2026-11-28T13:30:00Z"));
        assert!(planner.is_idle());
        let after = planner.poll(&rules, at("2026-11-28T13:30:00Z"), &utc());
        assert_eq!(
            after,
            Poll {
                wake_at: Some(at("2026-11-28T14:00:00Z")),
                ..Poll::default()
            }
        );
        let next = planner.poll(&rules, at("2026-11-28T14:00:00Z"), &utc());
        assert_eq!(starts(&next, &rules), [("slow", RunReason::Every)]);
    }

    #[test]
    fn a_clock_set_back_runs_the_rule_and_starts_counting_afresh() {
        let rules = rules(&[("sweep", r#"{ every = "6h" }"#)]);
        let mut planner = Planner::new();
        planner.observe(&[started("sweep", at("2030-01-01T00:00:00Z"))]);
        let poll = planner.poll(&rules, at("2026-11-28T12:00:00Z"), &utc());
        assert_eq!(starts(&poll, &rules), [("sweep", RunReason::Every)]);
        assert_eq!(poll.wake_at, Some(at("2026-11-28T18:00:00Z")));
    }

    #[test]
    fn a_calendar_rule_runs_when_its_time_comes() {
        let rules = rules(&[("nightly", r#"{ at = "03:00" }"#)]);
        let mut planner = Planner::new();
        planner.observe(&[started("nightly", at("2026-11-28T03:00:00Z"))]);

        let before = planner.poll(&rules, at("2026-11-28T22:00:00Z"), &utc());
        assert_eq!(
            before,
            Poll {
                wake_at: Some(at("2026-11-29T03:00:00Z")),
                ..Poll::default()
            }
        );

        let due = planner.poll(&rules, at("2026-11-29T03:00:00Z"), &utc());
        assert_eq!(starts(&due, &rules), [("nightly", RunReason::At)]);
        assert_eq!(due.wake_at, Some(at("2026-11-30T03:00:00Z")));
    }

    #[test]
    fn a_calendar_rule_that_never_ran_is_due_at_once() {
        let rules = rules(&[("nightly", r#"{ at = "03:00" }"#)]);
        let mut planner = Planner::new();
        let poll = planner.poll(&rules, at("2026-11-28T14:00:00Z"), &utc());
        assert_eq!(starts(&poll, &rules), [("nightly", RunReason::At)]);
        assert_eq!(poll.wake_at, Some(at("2026-11-29T03:00:00Z")));
    }

    #[test]
    fn a_calendar_rule_missed_while_away_runs_once_when_back() {
        let rules = rules(&[("nightly", r#"{ at = "03:00" }"#)]);
        let mut planner = Planner::new();
        planner.observe(&[started("nightly", at("2026-11-24T03:00:00Z"))]);

        // Four nights were missed; the machine is opened at nine.
        let back = planner.poll(&rules, at("2026-11-28T09:00:00Z"), &utc());
        assert_eq!(starts(&back, &rules), [("nightly", RunReason::At)]);
        planner.finished(&name("nightly"), at("2026-11-28T09:05:00Z"));
        let after = planner.poll(&rules, at("2026-11-28T09:06:00Z"), &utc());
        assert_eq!(
            after,
            Poll {
                wake_at: Some(at("2026-11-29T03:00:00Z")),
                ..Poll::default()
            }
        );
    }

    #[test]
    fn a_manual_run_before_the_time_does_not_cancel_the_scheduled_one() {
        let rules = rules(&[("nightly", r#"{ at = "03:00" }"#)]);
        let mut planner = Planner::new();
        planner.observe(&[started("nightly", at("2026-11-28T02:50:00Z"))]);
        let poll = planner.poll(&rules, at("2026-11-28T03:00:00Z"), &utc());
        assert_eq!(starts(&poll, &rules), [("nightly", RunReason::At)]);
    }

    #[test]
    fn calendar_times_are_local_to_the_zone() {
        let rules = rules(&[("nightly", r#"{ at = "03:00" }"#)]);
        let tokyo = TimeZone::fixed(tz::offset(9));
        let mut planner = Planner::new();
        // 03:00 in Tokyo is 18:00 UTC the day before.
        planner.observe(&[started("nightly", at("2026-11-27T18:00:00Z"))]);
        let before = planner.poll(&rules, at("2026-11-28T17:59:00Z"), &tokyo);
        assert_eq!(
            before,
            Poll {
                wake_at: Some(at("2026-11-28T18:00:00Z")),
                ..Poll::default()
            }
        );
        let due = planner.poll(&rules, at("2026-11-28T18:00:00Z"), &tokyo);
        assert_eq!(starts(&due, &rules), [("nightly", RunReason::At)]);
    }

    #[test]
    fn calendar_times_follow_daylight_saving_changes() {
        let paris = TimeZone::get("Europe/Paris").unwrap();
        let rules = rules(&[("early", r#"{ at = "02:30" }"#)]);

        // Winter time, UTC+1: 02:30 local is 01:30 UTC.
        assert_eq!(
            next_occurrence("02:30".parse().unwrap(), at("2026-03-27T12:00:00Z"), &paris),
            Some(at("2026-03-28T01:30:00Z"))
        );
        // On 29 March 2026 the clocks jump from 02:00 to 03:00, so 02:30 does
        // not exist; the rule runs an hour later by the clock, at 03:30 local.
        assert_eq!(
            next_occurrence("02:30".parse().unwrap(), at("2026-03-28T12:00:00Z"), &paris),
            Some(at("2026-03-29T01:30:00Z"))
        );
        // Summer time, UTC+2: 02:30 local is 00:30 UTC.
        assert_eq!(
            next_occurrence("02:30".parse().unwrap(), at("2026-03-29T12:00:00Z"), &paris),
            Some(at("2026-03-30T00:30:00Z"))
        );

        // And it still runs exactly once on the day of the change.
        let mut planner = Planner::new();
        planner.observe(&[started("early", at("2026-03-28T01:30:00Z"))]);
        let due = planner.poll(&rules, at("2026-03-29T01:30:00Z"), &paris);
        assert_eq!(starts(&due, &rules), [("early", RunReason::At)]);
        planner.finished(&name("early"), at("2026-03-29T01:31:00Z"));
        let after = planner.poll(&rules, at("2026-03-29T01:32:00Z"), &paris);
        assert_eq!(
            after,
            Poll {
                wake_at: Some(at("2026-03-30T00:30:00Z")),
                ..Poll::default()
            }
        );
    }

    #[test]
    fn login_rules_run_once_when_the_scheduler_starts() {
        let rules = rules(&[("hello", r#""login""#), ("by-hand", r#""manual""#)]);
        let mut planner = Planner::new();
        let first = planner.poll(&rules, at("2026-11-28T12:00:00Z"), &utc());
        assert_eq!(starts(&first, &rules), [("hello", RunReason::Login)]);
        assert_eq!(first.wake_at, None);

        planner.finished(&name("hello"), at("2026-11-28T12:00:01Z"));
        let later = planner.poll(&rules, at("2026-11-29T12:00:00Z"), &utc());
        assert_eq!(later, Poll::default());
    }

    #[test]
    fn a_login_rule_added_after_the_start_waits_for_the_next_start() {
        let mut planner = Planner::new();
        planner.poll(&[], at("2026-11-28T12:00:00Z"), &utc());
        let rules = rules(&[("hello", r#""login""#)]);
        assert_eq!(
            planner.poll(&rules, at("2026-11-28T12:01:00Z"), &utc()),
            Poll::default()
        );
    }

    #[test]
    fn manual_rules_are_never_scheduled() {
        let rules = rules(&[("by-hand", r#""manual""#)]);
        let mut planner = Planner::new();
        assert_eq!(
            planner.poll(&rules, at("2026-11-28T12:00:00Z"), &utc()),
            Poll::default()
        );
    }

    #[test]
    fn a_watch_rule_runs_once_its_paths_have_been_quiet() {
        let rules = rules(&[("inbox", r#"{ watch = ["~/Downloads"] }"#)]);
        let inbox = name("inbox");
        let mut planner = Planner::new();
        assert_eq!(
            planner.poll(&rules, at("2026-11-28T12:00:00Z"), &utc()),
            Poll::default()
        );

        // A burst of changes: each one restarts the wait.
        planner.path_changed(&inbox, at("2026-11-28T12:00:10Z"));
        planner.path_changed(&inbox, at("2026-11-28T12:00:11Z"));
        let waiting = planner.poll(&rules, at("2026-11-28T12:00:12Z"), &utc());
        assert_eq!(
            waiting,
            Poll {
                wake_at: Some(at("2026-11-28T12:00:13Z")),
                ..Poll::default()
            }
        );

        let quiet = planner.poll(&rules, at("2026-11-28T12:00:13Z"), &utc());
        assert_eq!(starts(&quiet, &rules), [("inbox", RunReason::Watch)]);
        assert_eq!(quiet.wake_at, None);
    }

    #[test]
    fn changes_during_and_just_after_a_run_are_taken_to_be_its_own() {
        let rules = rules(&[("inbox", r#"{ watch = ["~/Downloads"] }"#)]);
        let inbox = name("inbox");
        let mut planner = Planner::new();
        planner.path_changed(&inbox, at("2026-11-28T12:00:00Z"));
        planner.poll(&rules, at("2026-11-28T12:00:02Z"), &utc());

        // While it runs, and for the quiet period after, changes are ignored.
        planner.path_changed(&inbox, at("2026-11-28T12:00:03Z"));
        planner.finished(&inbox, at("2026-11-28T12:00:05Z"));
        planner.path_changed(&inbox, at("2026-11-28T12:00:06Z"));
        assert_eq!(
            planner.poll(&rules, at("2026-11-28T12:00:30Z"), &utc()),
            Poll::default()
        );

        // A later change counts again.
        planner.path_changed(&inbox, at("2026-11-28T12:00:07Z"));
        let again = planner.poll(&rules, at("2026-11-28T12:00:09Z"), &utc());
        assert_eq!(starts(&again, &rules), [("inbox", RunReason::Watch)]);
    }

    #[test]
    fn several_rules_are_started_in_config_order_and_wake_for_the_soonest() {
        let rules = rules(&[
            ("hourly", r#"{ every = "1h" }"#),
            ("by-hand", r#""manual""#),
            ("nightly", r#"{ at = "03:00" }"#),
            ("hello", r#""login""#),
        ]);
        let mut planner = Planner::new();
        planner.observe(&[started("nightly", at("2026-11-28T03:00:00Z"))]);
        let poll = planner.poll(&rules, at("2026-11-28T12:00:00Z"), &utc());
        assert_eq!(
            starts(&poll, &rules),
            [("hourly", RunReason::Every), ("hello", RunReason::Login)]
        );
        assert_eq!(poll.wake_at, Some(at("2026-11-28T13:00:00Z")));
    }

    #[test]
    fn next_says_when_each_kind_of_rule_is_due_and_changes_nothing() {
        let rules = rules(&[
            ("sweep", r#"{ every = "6h" }"#),
            ("nightly", r#"{ at = "03:00" }"#),
            ("fresh", r#"{ every = "1h" }"#),
            ("inbox", r#"{ watch = ["/tmp"] }"#),
            ("hello", r#""login""#),
            ("byhand", r#""manual""#),
        ]);
        let mut planner = Planner::new();
        planner.observe(&[
            started("sweep", at("2026-11-28T10:00:00Z")),
            started("nightly", at("2026-11-28T03:00:00Z")),
        ]);
        let now = at("2026-11-28T12:00:00Z");
        let next: Vec<Next> = rules
            .iter()
            .map(|rule| planner.next(rule, now, &utc()))
            .collect();
        assert_eq!(
            next,
            [
                Next::At(at("2026-11-28T16:00:00Z")),
                Next::At(at("2026-11-29T03:00:00Z")),
                // Never ran: due at once.
                Next::Now,
                Next::OnChange,
                Next::AtLogin,
                Next::Manual,
            ]
        );

        // Asking is not starting: the rule that never ran is still due, and
        // a poll still starts the login rule.
        assert_eq!(planner.next(&rules[2], now, &utc()), Next::Now);
        let poll = planner.poll(&rules, now, &utc());
        assert_eq!(
            starts(&poll, &rules),
            [("fresh", RunReason::Every), ("hello", RunReason::Login)]
        );
    }

    #[test]
    fn next_counts_the_quiet_period_after_a_change() {
        let rules = rules(&[("inbox", r#"{ watch = ["/tmp"] }"#)]);
        let mut planner = Planner::new();
        planner.path_changed(&name("inbox"), at("2026-11-28T12:00:00Z"));
        assert_eq!(
            planner.next(&rules[0], at("2026-11-28T12:00:01Z"), &utc()),
            Next::At(at("2026-11-28T12:00:02Z"))
        );
        assert_eq!(
            planner.next(&rules[0], at("2026-11-28T12:00:05Z"), &utc()),
            Next::Now
        );
    }
}
