//! `nap daemon`: the resident scheduler.
//!
//! One loop owns all the state. It asks the [`Planner`] what is due, starts
//! each due rule on a thread of its own, and then sleeps until the planner's
//! next deadline or until something happens: a rule finishes, a watched path
//! changes, or a signal asks it to stop. It never sleeps for more than a
//! minute, and compares wall-clock times when it wakes, which is how it
//! notices that the machine was asleep without any platform hook.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Display;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, SystemTime};

use anyhow::{Context, bail};
use jiff::tz::TimeZone;
use jiff::{Timestamp, Zoned};

use crate::cli::output;
use crate::engine::{
    Attempt, Clock, HistoryStore, JsonlHistory, Live, PendingStore, Planner, RunContext, RunError,
    RunReason, Senses, SystemClock, run_triggered,
};
use crate::env::Env;
use crate::files::Files;
use crate::manifest::{LoadError, Rule, RuleName, Trigger};
use crate::platform::{
    FsItems, FsWatcher, InstanceLock, Interrupt, PendingConfirmations, SystemFacts, ToolNotifier,
    UnixProcessRunner,
};

/// The longest the loop sleeps before looking at the clock, the config and
/// the history again.
const MAX_SLEEP: Duration = Duration::from_secs(60);

/// How long the config file must go unchanged before it is loaded, so that a
/// file still being written (truncated, then filled) is not read half-way.
const SETTLE: Duration = Duration::from_millis(250);

/// A log file larger than this is set aside when the daemon starts.
const MAX_LOG_BYTES: u64 = 10 * 1024 * 1024;

/// How long to wait for running rules when stopping: the runner's own grace
/// period, and a little more for the bookkeeping after it.
const STOP_TIMEOUT: Duration = Duration::from_secs(UnixProcessRunner::GRACE.as_secs() + 5);

enum Event {
    /// A signal asked the daemon to stop.
    Stop,
    /// Something changed under these watched paths.
    Changed(BTreeSet<PathBuf>),
    /// A rule's run ended.
    Finished { rule: RuleName, summary: String },
}

/// Runs the scheduler until it is told to stop.
pub fn execute(files: &Files, env: &Env, log_file: Option<PathBuf>) -> anyhow::Result<ExitCode> {
    let config_path = files.config()?;
    let history_path = files.history()?;
    let lock_path = files.daemon_lock()?;
    let pending = PendingStore::new(files.pending()?);

    let log = match &log_file {
        Some(path) => {
            let file = open_log(path)
                .with_context(|| format!("cannot open the log file `{}`", path.display()))?;
            Log {
                file: Some(Arc::new(file)),
            }
        }
        None => Log { file: None },
    };

    let Some(_lock) = InstanceLock::acquire(&lock_path)
        .with_context(|| format!("cannot take the lock `{}`", lock_path.display()))?
    else {
        bail!("another `nap daemon` is already running");
    };

    let (sender, events) = mpsc::channel();
    let interrupt = Interrupt::on_signals_notify({
        let sender = sender.clone();
        move || {
            let _ = sender.send(Event::Stop);
        }
    })
    .context("cannot listen for signals")?;
    let watcher = FsWatcher::new({
        let sender = sender.clone();
        move |paths| {
            let _ = sender.send(Event::Changed(paths));
        }
    });
    let watcher = match watcher {
        Ok(watcher) => Some(watcher),
        Err(reason) => {
            log.line(format_args!(
                "cannot watch for file changes, so `watch` rules will not run: {reason}"
            ));
            None
        }
    };

    log.line(format_args!(
        "nap daemon started (pid {})",
        std::process::id()
    ));
    // Requests left by a daemon that is gone can no longer be answered.
    match pending.clear() {
        Ok(0) => {}
        Ok(count) => log.line(format_args!(
            "removed {count} request(s) for confirmation left by an earlier daemon"
        )),
        Err(error) => log.line(format_args!("{error}")),
    }
    let mut scheduler = Scheduler {
        home: env.home().map(Path::to_path_buf),
        config_path,
        config_stamp: None,
        config_seen: false,
        rules: Vec::new(),
        watched: BTreeMap::new(),
        watcher,
        history: JsonlHistory::new(history_path),
        history_stamp: None,
        pending,
        planner: Planner::new(),
        interrupt,
        sender,
        log,
    };
    scheduler.run(&events);
    Ok(ExitCode::SUCCESS)
}

struct Scheduler {
    home: Option<PathBuf>,
    config_path: PathBuf,
    config_stamp: Option<Stamp>,
    config_seen: bool,
    rules: Vec<Rule>,
    /// Which rules watch each path, keyed by the path with `~` expanded.
    watched: BTreeMap<PathBuf, Vec<RuleName>>,
    watcher: Option<FsWatcher>,
    history: JsonlHistory,
    history_stamp: Option<Stamp>,
    pending: PendingStore,
    planner: Planner,
    interrupt: Interrupt,
    sender: mpsc::Sender<Event>,
    log: Log,
}

impl Scheduler {
    fn run(&mut self, events: &mpsc::Receiver<Event>) {
        loop {
            self.reload_config_if_changed();
            self.read_history_if_changed();

            let now = SystemClock.now();
            let poll = self.planner.poll(&self.rules, now, &TimeZone::system());
            for rule in &poll.skipped {
                self.log.line(format_args!(
                    "rule `{rule}` is due but still running; skipped"
                ));
            }
            for start in &poll.start {
                if let Some(rule) = self.rules.get(start.index).cloned() {
                    self.start(rule, start.reason);
                }
            }

            let sleep = poll
                .wake_at
                .map_or(MAX_SLEEP, |wake_at| until(now, wake_at).min(MAX_SLEEP));
            match events.recv_timeout(sleep) {
                Ok(Event::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(event) => self.handle(event),
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        self.stop(events);
    }

    fn handle(&mut self, event: Event) {
        let now = SystemClock.now();
        match event {
            Event::Stop => {}
            Event::Changed(paths) => {
                for rule in paths
                    .iter()
                    .filter_map(|path| self.watched.get(path))
                    .flatten()
                {
                    self.planner.path_changed(rule, now);
                }
            }
            Event::Finished { rule, summary } => {
                self.planner.finished(&rule, now);
                self.log.line(summary);
            }
        }
    }

    /// Stops running rules and waits for them to end. Their runners share
    /// the interrupt flag, so raising it is what stops them.
    fn stop(&mut self, events: &mpsc::Receiver<Event>) {
        self.interrupt.raise();
        if !self.planner.is_idle() {
            self.log.line("stopping; waiting for running rules to stop");
        }
        while !self.planner.is_idle() {
            match events.recv_timeout(STOP_TIMEOUT) {
                Ok(event) => self.handle(event),
                Err(_) => {
                    self.log.line("gave up waiting for running rules");
                    break;
                }
            }
        }
        self.log.line("nap daemon stopped");
    }

    /// Runs `rule` on its own thread, which reports back with an event.
    fn start(&mut self, rule: Rule, reason: RunReason) {
        let name = rule.name.clone();
        self.log
            .line(format_args!("rule `{name}` is due ({})", reason.as_str()));

        let mut runner = UnixProcessRunner::new(self.interrupt.clone());
        if let Some(file) = &self.log.file {
            runner = runner.with_output(Arc::clone(file));
        }
        let mut effects = Live {
            processes: runner,
            notifier: ToolNotifier::system(),
            history: self.history.clone(),
            confirmations: PendingConfirmations::new(self.pending.clone(), self.interrupt.clone()),
        };
        let home = self.home.clone();
        let done = Done {
            sender: self.sender.clone(),
            rule: name.clone(),
            summary: None,
        };

        let spawned = thread::Builder::new()
            .name(format!("nap-rule-{name}"))
            .spawn(move || {
                // Take the whole guard into this thread: it reports the rule as
                // finished when the thread ends, even if it ends by panicking, so
                // a rule can never be left marked as running.
                let done = done;
                let context = RunContext {
                    home: home.as_deref(),
                    reason,
                    clock: &SystemClock,
                };
                let mut senses = Senses {
                    facts: &mut SystemFacts::system(),
                    items: &mut FsItems,
                };
                let summary = match run_triggered(&rule, context, &mut senses, &mut effects) {
                    Ok(Attempt::Ran(record)) => output::run_summary(&record),
                    Ok(Attempt::Skipped(evaluation)) => format!(
                        "rule `{}` skipped: its `when` condition does not hold ({})",
                        rule.name,
                        evaluation.failing()
                    ),
                    Err(RunError::NotRecorded { record, source }) => {
                        let summary = output::run_summary(&record);
                        format!("{summary}; the run was not recorded: {}", source.chain())
                    }
                    Err(error @ RunError::HomeUnknown { .. }) => error.to_string(),
                };
                done.finish(summary);
            });
        if let Err(error) = spawned {
            // The closure, and the guard with it, was dropped unrun, which
            // has already reported the rule as finished.
            self.log.line(format_args!(
                "cannot start a thread for rule `{name}`: {error}"
            ));
        }
    }

    /// Loads the config if its file changed, until it stops changing: an
    /// edit made while loading, before the watcher covers the config's
    /// directory, raises no event and would otherwise wait for the next
    /// minute.
    fn reload_config_if_changed(&mut self) {
        while self.load_config_if_changed() {}
    }

    /// Loads the config if its file changed, and says whether it did. A file
    /// changed moments ago may still be being written, so it is given
    /// [`SETTLE`] first; if it changes again after that, it is loaded again.
    fn load_config_if_changed(&mut self) -> bool {
        let mut stamp = Stamp::of(&self.config_path);
        if self.config_seen && stamp == self.config_stamp {
            return false;
        }
        if let Some(wait) = stamp.and_then(|stamp| stamp.unsettled(SystemTime::now())) {
            thread::sleep(wait);
            stamp = Stamp::of(&self.config_path);
        }
        self.config_seen = true;
        self.config_stamp = stamp;

        let path = self.config_path.display();
        let kept = self.rules.len();
        match crate::manifest::load_file(&self.config_path) {
            Ok(loaded) => {
                self.rules = loaded.into_config().rules;
                let noun = if self.rules.len() == 1 {
                    "rule"
                } else {
                    "rules"
                };
                self.log
                    .line(format_args!("loaded `{path}`: {} {noun}", self.rules.len()));
            }
            Err(LoadError::Invalid(errors)) => {
                self.log.line(format_args!(
                    "{errors}; still using the {kept} rule(s) loaded before"
                ));
                self.log
                    .block(&output::diagnostics::render(errors.diagnostics(), false));
            }
            Err(LoadError::Read { source, .. }) => {
                self.log.line(format_args!(
                    "cannot read config file `{path}`: {source}; still using the {kept} rule(s) loaded before"
                ));
            }
        }
        // Whatever happened, keep watching: the rules' paths if they changed,
        // and the config's own directory so that a fix is noticed at once.
        self.watch_paths();
        true
    }

    /// Points the file watcher at the paths of the current `watch` rules.
    fn watch_paths(&mut self) {
        self.watched.clear();
        for rule in &self.rules {
            let Trigger::Watch(paths) = &rule.trigger else {
                continue;
            };
            for path in paths.as_slice() {
                match path.expand(self.home.as_deref()) {
                    Ok(path) => self
                        .watched
                        .entry(path)
                        .or_default()
                        .push(rule.name.clone()),
                    Err(error) => self.log.line(format_args!("rule `{}`: {error}", rule.name)),
                }
            }
        }
        let Some(watcher) = &mut self.watcher else {
            return;
        };
        let mut paths: BTreeSet<PathBuf> = self.watched.keys().cloned().collect();
        // Also watch the directory the config is in (not the file: editors
        // replace it), so that an edit wakes the loop and is loaded at once
        // rather than at the next minute.
        paths.insert(match self.config_path.parent() {
            Some(directory) if !directory.as_os_str().is_empty() => directory.to_owned(),
            _ => PathBuf::from("."),
        });
        for (path, reason) in watcher.set_paths(&paths) {
            self.log
                .line(format_args!("cannot watch `{}`: {reason}", path.display()));
        }
    }

    /// Picks up runs recorded by anyone, including `nap run` in a terminal,
    /// so that intervals count from a rule's real last start.
    fn read_history_if_changed(&mut self) {
        let stamp = Stamp::of(self.history.path());
        if stamp == self.history_stamp {
            return;
        }
        self.history_stamp = stamp;
        match self.history.read() {
            Ok(history) => self.planner.observe(&history.records),
            Err(error) => self.log.line(format_args!("{error}")),
        }
    }
}

/// Reports a rule as finished when dropped.
struct Done {
    sender: mpsc::Sender<Event>,
    rule: RuleName,
    summary: Option<String>,
}

impl Done {
    /// Reports the rule as finished, with how it went.
    fn finish(mut self, summary: String) {
        self.summary = Some(summary);
    }
}

impl Drop for Done {
    fn drop(&mut self) {
        let summary = self
            .summary
            .take()
            .unwrap_or_else(|| format!("rule `{}` did not run to completion", self.rule));
        let _ = self.sender.send(Event::Finished {
            rule: self.rule.clone(),
            summary,
        });
    }
}

/// How long from `now` until `later`, and a hair more so the loop does not
/// wake just before a deadline.
fn until(now: Timestamp, later: Timestamp) -> Duration {
    let wait = Duration::try_from(later.duration_since(now)).unwrap_or(Duration::ZERO);
    wait + Duration::from_millis(5)
}

/// What a file looked like when it was last read: enough to tell that it
/// has changed since.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    modified: Option<SystemTime>,
    len: u64,
}

impl Stamp {
    /// `None` if the file cannot be examined, for example because it does
    /// not exist.
    fn of(path: &Path) -> Option<Self> {
        let metadata = fs::metadata(path).ok()?;
        Some(Self {
            modified: metadata.modified().ok(),
            len: metadata.len(),
        })
    }

    /// How much longer until the file has gone [`SETTLE`] unchanged as of
    /// `now`, or `None` if it already has. A modification time in the future
    /// (a clock set back) counts as settled rather than delaying forever.
    fn unsettled(&self, now: SystemTime) -> Option<Duration> {
        let age = now.duration_since(self.modified?).ok()?;
        SETTLE.checked_sub(age).filter(|wait| !wait.is_zero())
    }
}

/// Where the daemon writes what it is doing: a file it owns, or stderr.
#[derive(Clone)]
struct Log {
    file: Option<Arc<File>>,
}

impl Log {
    /// Writes one line, prefixed with the local time.
    fn line(&self, message: impl Display) {
        let time = Zoned::now().strftime("%Y-%m-%d %H:%M:%S");
        self.block(&format!("{time} {message}\n"));
    }

    /// Writes text as it is. A log that cannot be written to is not worth
    /// stopping the scheduler for, so failures are ignored.
    fn block(&self, text: &str) {
        let _ = match &self.file {
            // Commands append their output to the same file; a single write
            // keeps each line whole.
            Some(file) => (&**file).write_all(text.as_bytes()),
            None => io::stderr().lock().write_all(text.as_bytes()),
        };
    }
}

/// Opens the log for appending. A log that has grown past
/// [`MAX_LOG_BYTES`] is first renamed to `<name>.old`, replacing the
/// previous one, so the two together bound the space used.
fn open_log(path: &Path) -> io::Result<File> {
    if let Some(directory) = path.parent() {
        fs::create_dir_all(directory)?;
    }
    if fs::metadata(path).is_ok_and(|metadata| metadata.len() > MAX_LOG_BYTES) {
        let mut old = path.as_os_str().to_owned();
        old.push(".old");
        fs::rename(path, old)?;
    }
    File::options().create(true).append(true).open(path)
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn a_small_log_is_appended_to() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("state/nap/daemon.log");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "earlier\n").unwrap();

        let log = Log {
            file: Some(Arc::new(open_log(&path).unwrap())),
        };
        log.block("later\n");
        assert_eq!(fs::read_to_string(&path).unwrap(), "earlier\nlater\n");
        assert!(!directory.path().join("state/nap/daemon.log.old").exists());
    }

    #[test]
    fn a_large_log_is_set_aside_replacing_the_previous_one() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("daemon.log");
        let old = directory.path().join("daemon.log.old");
        fs::write(&old, "ancient").unwrap();
        // A sparse file: large without writing ten megabytes.
        File::create(&path)
            .unwrap()
            .set_len(MAX_LOG_BYTES + 1)
            .unwrap();

        let log = Log {
            file: Some(Arc::new(open_log(&path).unwrap())),
        };
        log.block("fresh\n");
        assert_eq!(fs::read_to_string(&path).unwrap(), "fresh\n");
        assert_eq!(fs::metadata(&old).unwrap().len(), MAX_LOG_BYTES + 1);
    }

    #[test]
    fn log_lines_start_with_the_local_time() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("daemon.log");
        let log = Log {
            file: Some(Arc::new(open_log(&path).unwrap())),
        };
        log.line("hello");

        let text = fs::read_to_string(&path).unwrap();
        let (time, message) = text.split_at(19);
        assert_eq!(message, " hello\n");
        let shape: String = time
            .chars()
            .map(|c| if c.is_ascii_digit() { '0' } else { c })
            .collect();
        assert_eq!(shape, "0000-00-00 00:00:00");
    }

    #[test]
    fn waits_until_just_after_a_deadline_and_never_a_negative_time() {
        let now: Timestamp = "2026-11-28T12:00:00Z".parse().unwrap();
        let later: Timestamp = "2026-11-28T12:00:10Z".parse().unwrap();
        assert_eq!(until(now, later), Duration::from_millis(10_005));
        assert_eq!(until(later, now), Duration::from_millis(5));
    }

    #[test]
    fn a_stamp_changes_when_the_file_does() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("nap.toml");
        assert_eq!(Stamp::of(&path), None);
        fs::write(&path, "one").unwrap();
        let first = Stamp::of(&path);
        assert!(first.is_some());
        fs::write(&path, "longer").unwrap();
        assert_ne!(Stamp::of(&path), first);
    }

    #[test]
    fn a_file_modified_just_now_is_not_settled() {
        let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000);
        let stamp = Stamp {
            modified: Some(modified),
            len: 1,
        };
        let soon = modified + Duration::from_millis(100);
        assert_eq!(
            stamp.unsettled(soon),
            Some(SETTLE - Duration::from_millis(100))
        );
        assert_eq!(stamp.unsettled(modified + SETTLE), None);
        assert_eq!(stamp.unsettled(modified + Duration::from_secs(60)), None);
        // A clock set back: the file is from the future.
        assert_eq!(stamp.unsettled(modified - Duration::from_secs(1)), None);
        let unknown = Stamp {
            modified: None,
            len: 1,
        };
        assert_eq!(unknown.unsettled(soon), None);
    }
}
