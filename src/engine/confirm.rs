//! Asking a person before a rule with `confirm` runs.
//!
//! When the scheduler fires such a rule it posts a [`Request`]: one JSON
//! file per rule in a directory next to the history. `nap confirm` and
//! `nap skip` write the answer into that file, and the run that posted it
//! picks the answer up, removes the file and goes on. The file is the only
//! state the daemon and those commands share.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use super::effects::{CommandSpec, Notification};
use super::items::Candidate;
use crate::manifest::RuleName;

/// A rule asking for a yes before it runs.
///
/// Its JSON form is what `nap pending --json` prints, so it is part of the
/// same compatibility contract as the history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// The rule that asks.
    pub rule: RuleName,
    /// When it asked. Also what ties an answer to this firing and no other.
    pub asked_at: Timestamp,
    /// When the request expires unanswered.
    pub deadline: Timestamp,
    /// The command that would run, with `~` expanded.
    pub command: RequestCommand,
    /// For a rule with `for-each`: the items it would run in, in order. A
    /// yes covers these and no others.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<RequestItem>>,
    /// The answer, once given. Absent while the request waits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<Reply>,
}

/// The command a request is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestCommand {
    /// The program and its arguments.
    pub argv: Vec<String>,
    /// The directory it would run in. Absent for a `for-each` rule, whose
    /// command runs in each item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Variables set on top of the inherited environment.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// The command's timeout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

/// One item a request is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestItem {
    /// The item: a directory.
    pub path: String,
    /// The size measured when the rule asked.
    pub size_bytes: u64,
    /// How long ago it was last modified, when the rule asked.
    pub age_ms: u64,
}

/// What a person answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reply {
    /// `nap confirm`: run it.
    Yes,
    /// `nap skip`: do not.
    No,
}

/// How waiting for an answer ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// Someone said yes.
    Yes,
    /// Someone said no.
    No,
    /// The deadline passed, or the request was removed, with no answer.
    None,
    /// Nap was asked to stop while waiting.
    Interrupted,
}

impl Request {
    /// The request a rule makes at `asked_at` to run `command`, in `items`
    /// for a `for-each` rule, waiting `within` for an answer.
    pub fn new(
        rule: RuleName,
        asked_at: Timestamp,
        within: Duration,
        command: &CommandSpec,
        items: Option<&[Candidate]>,
    ) -> Self {
        let text = |value: &std::ffi::OsStr| value.to_string_lossy().into_owned();
        let argv = std::iter::once(text(&command.program))
            .chain(command.args.iter().map(|arg| text(arg)))
            .collect();
        Self {
            rule,
            asked_at,
            deadline: asked_at.checked_add(within).unwrap_or(Timestamp::MAX),
            command: RequestCommand {
                argv,
                cwd: command.cwd.as_deref().map(|cwd| text(cwd.as_os_str())),
                env: command.env.clone(),
                timeout_ms: command.timeout.map(millis),
            },
            items: items.map(|items| {
                items
                    .iter()
                    .map(|item| RequestItem {
                        path: text(item.path.as_os_str()),
                        size_bytes: item.size.get(),
                        age_ms: millis(item.age),
                    })
                    .collect()
            }),
            answer: None,
        }
    }

    /// The items a yes covers, or `None` for a rule without `for-each`.
    pub fn approved(&self) -> Option<BTreeSet<PathBuf>> {
        self.items
            .as_ref()
            .map(|items| items.iter().map(|item| PathBuf::from(&item.path)).collect())
    }

    /// The notification that tells the person a request is waiting.
    pub fn notification(&self) -> Notification {
        let rule = &self.rule;
        let command = self.command.argv.join(" ");
        let what = match &self.items {
            Some(items) if items.len() == 1 => format!("`{command}` in 1 item"),
            Some(items) => format!("`{command}` in {} items", items.len()),
            None => format!("`{command}`"),
        };
        Notification {
            title: format!("{rule} asks to run"),
            body: format!(
                "Wants to run {what}. Answer with `nap confirm {rule}` or `nap skip {rule}`; `nap pending` shows the details."
            ),
        }
    }
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Asks for confirmation and waits for the answer. Implemented by the
/// platform, which knows how to wait without stopping Nap from stopping.
pub trait Confirmations {
    /// Makes `request` visible, so that it can be answered.
    fn post(&mut self, request: &Request) -> Result<(), PendingError>;

    /// Waits for `request` to be answered, to expire or to be removed, and
    /// removes it.
    fn wait(&mut self, request: &Request) -> Result<Answer, PendingError>;

    /// Removes `request` unanswered, for when it cannot be announced.
    fn withdraw(&mut self, request: &Request);
}

/// Pending requests could not be read or written.
#[derive(Debug, thiserror::Error)]
pub enum PendingError {
    /// A request could not be written.
    #[error("cannot write the request `{}`", path.display())]
    Write {
        /// The request file.
        path: PathBuf,
        /// What went wrong.
        #[source]
        source: io::Error,
    },
    /// A request, or the directory of requests, could not be read.
    #[error("cannot read `{}`", path.display())]
    Read {
        /// The file or directory.
        path: PathBuf,
        /// What went wrong.
        #[source]
        source: io::Error,
    },
}

/// Why an answer was not taken.
#[derive(Debug, thiserror::Error)]
pub enum AnswerError {
    /// The rule is not asking anything.
    #[error("rule `{0}` is not waiting for an answer")]
    NotWaiting(RuleName),
    /// The request's deadline has passed.
    #[error("the request from rule `{}` has expired", .0.rule)]
    Expired(Box<Request>),
    /// Someone answered already.
    #[error("the request from rule `{}` has already been answered", .0.rule)]
    Answered(Box<Request>),
    /// The request could not be read or written.
    #[error(transparent)]
    Store(#[from] PendingError),
}

/// The requests waiting for an answer, as read from their directory.
#[derive(Debug, Default)]
pub struct ReadPending {
    /// The requests, oldest first.
    pub requests: Vec<Request>,
    /// Files that are not requests Nap can read.
    pub unreadable: Vec<PathBuf>,
}

/// Requests kept as one JSON file per rule in a directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingStore {
    directory: PathBuf,
}

impl PendingStore {
    /// Requests kept in `directory`, which need not exist yet.
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
        }
    }

    fn path(&self, rule: &RuleName) -> PathBuf {
        // Rule names are letters, digits, `-` and `_`: always a plain file
        // name.
        self.directory.join(format!("{rule}.json"))
    }

    /// Writes `request`, replacing any earlier one from the same rule.
    pub fn post(&self, request: &Request) -> Result<(), PendingError> {
        self.write(&self.path(&request.rule), request)
    }

    /// The request `rule` has waiting, if any.
    pub fn read(&self, rule: &RuleName) -> Result<Option<Request>, PendingError> {
        let path = self.path(rule);
        read_request(&path).map_err(|source| PendingError::Read { path, source })
    }

    /// Every request, answered or not, oldest first.
    pub fn list(&self) -> Result<ReadPending, PendingError> {
        let read_error = |source| PendingError::Read {
            path: self.directory.clone(),
            source,
        };
        let entries = match fs::read_dir(&self.directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(ReadPending::default());
            }
            Err(source) => return Err(read_error(source)),
        };
        let mut pending = ReadPending::default();
        for entry in entries {
            let path = entry.map_err(read_error)?.path();
            if path.extension().is_none_or(|extension| extension != "json") {
                continue;
            }
            match read_request(&path) {
                Ok(Some(request)) => pending.requests.push(request),
                // Answered and removed while listing.
                Ok(None) => {}
                Err(_) => pending.unreadable.push(path),
            }
        }
        pending
            .requests
            .sort_by(|a, b| (a.asked_at, &a.rule).cmp(&(b.asked_at, &b.rule)));
        pending.unreadable.sort();
        Ok(pending)
    }

    /// Answers the request `rule` has waiting, as of `now`.
    pub fn answer(
        &self,
        rule: &RuleName,
        reply: Reply,
        now: Timestamp,
    ) -> Result<Request, AnswerError> {
        let Some(mut request) = self.read(rule)? else {
            return Err(AnswerError::NotWaiting(rule.clone()));
        };
        if request.answer.is_some() {
            return Err(AnswerError::Answered(Box::new(request)));
        }
        if now >= request.deadline {
            return Err(AnswerError::Expired(Box::new(request)));
        }
        request.answer = Some(reply);
        self.write(&self.path(rule), &request)?;
        Ok(request)
    }

    /// Removes `request`, unless the file now holds a later one.
    pub fn remove(&self, request: &Request) -> Result<(), PendingError> {
        match self.read(&request.rule)? {
            Some(found) if found.asked_at == request.asked_at => {}
            _ => return Ok(()),
        }
        let path = self.path(&request.rule);
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(source) => Err(PendingError::Write { path, source }),
        }
    }

    /// Removes every request: those a daemon that is no longer running left
    /// behind. Says how many there were.
    pub fn clear(&self) -> Result<usize, PendingError> {
        let read_error = |source| PendingError::Read {
            path: self.directory.clone(),
            source,
        };
        let entries = match fs::read_dir(&self.directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(source) => return Err(read_error(source)),
        };
        let mut removed = 0;
        for entry in entries {
            let path = entry.map_err(read_error)?.path();
            if path
                .extension()
                .is_some_and(|extension| extension == "json")
            {
                fs::remove_file(&path).map_err(|source| PendingError::Write {
                    path: path.clone(),
                    source,
                })?;
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// Writes the whole file at once: to a temporary name, then renamed, so
    /// a reader never sees half a request.
    fn write(&self, path: &Path, request: &Request) -> Result<(), PendingError> {
        let write_error = |source| PendingError::Write {
            path: path.to_owned(),
            source,
        };
        let mut text =
            serde_json::to_string_pretty(request).map_err(|error| write_error(error.into()))?;
        text.push('\n');
        fs::create_dir_all(&self.directory).map_err(write_error)?;
        let mut temporary = path.as_os_str().to_owned();
        temporary.push(format!(".{}.tmp", std::process::id()));
        fs::write(&temporary, text).map_err(write_error)?;
        fs::rename(&temporary, path).map_err(write_error)
    }
}

fn read_request(path: &Path) -> io::Result<Option<Request>> {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).map(Some).map_err(Into::into),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::manifest::Bytes;

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    fn command() -> CommandSpec {
        CommandSpec {
            program: "git".into(),
            args: vec!["clean".into(), "-fdx".into()],
            cwd: None,
            env: BTreeMap::new(),
            timeout: Some(Duration::from_secs(600)),
        }
    }

    fn request(rule: &str) -> Request {
        let items = [Candidate {
            path: PathBuf::from("/home/nap/code/old"),
            size: Bytes::new(1 << 30),
            age: Duration::from_secs(90 * 24 * 3600),
        }];
        Request::new(
            rule.parse().unwrap(),
            at("2026-11-28T12:00:00Z"),
            Duration::from_secs(2 * 3600),
            &command(),
            Some(&items),
        )
    }

    #[test]
    fn the_file_format_is_stable() {
        insta::assert_snapshot!(serde_json::to_string_pretty(&request("clean")).unwrap());
    }

    #[test]
    fn a_yes_covers_the_items_shown() {
        assert_eq!(
            request("clean").approved(),
            Some(BTreeSet::from([PathBuf::from("/home/nap/code/old")]))
        );
        let plain = Request::new(
            "clean".parse().unwrap(),
            at("2026-11-28T12:00:00Z"),
            Duration::from_secs(60),
            &command(),
            None,
        );
        assert_eq!(plain.approved(), None);
    }

    #[test]
    fn the_notification_says_how_to_answer() {
        let notification = request("clean").notification();
        assert_eq!(notification.title, "clean asks to run");
        assert_eq!(
            notification.body,
            "Wants to run `git clean -fdx` in 1 item. Answer with `nap confirm clean` or `nap skip clean`; `nap pending` shows the details."
        );
    }

    #[test]
    fn requests_are_posted_listed_answered_and_removed() {
        let directory = TempDir::new().unwrap();
        let store = PendingStore::new(directory.path().join("pending"));
        assert!(store.list().unwrap().requests.is_empty());

        let first = request("clean");
        let mut second = request("prune");
        second.asked_at = at("2026-11-28T11:00:00Z");
        store.post(&first).unwrap();
        store.post(&second).unwrap();
        fs::write(directory.path().join("pending/junk.json"), "{").unwrap();

        let listed = store.list().unwrap();
        assert_eq!(listed.requests, [second.clone(), first.clone()]);
        assert_eq!(
            listed.unreadable,
            [directory.path().join("pending/junk.json")]
        );

        let rule = first.rule.clone();
        let answered = store
            .answer(&rule, Reply::Yes, at("2026-11-28T12:30:00Z"))
            .unwrap();
        assert_eq!(answered.answer, Some(Reply::Yes));
        assert_eq!(store.read(&rule).unwrap(), Some(answered));
        assert!(matches!(
            store.answer(&rule, Reply::No, at("2026-11-28T12:31:00Z")),
            Err(AnswerError::Answered(_))
        ));

        store.remove(&first).unwrap();
        assert_eq!(store.read(&rule).unwrap(), None);
        assert!(matches!(
            store.answer(&rule, Reply::Yes, at("2026-11-28T12:32:00Z")),
            Err(AnswerError::NotWaiting(_))
        ));
        assert_eq!(store.clear().unwrap(), 2);
        assert!(store.list().unwrap().requests.is_empty());
    }

    #[test]
    fn an_expired_request_cannot_be_answered() {
        let directory = TempDir::new().unwrap();
        let store = PendingStore::new(directory.path());
        let request = request("clean");
        store.post(&request).unwrap();
        let error = store
            .answer(&request.rule, Reply::Yes, request.deadline)
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "the request from rule `clean` has expired"
        );
        assert_eq!(store.read(&request.rule).unwrap().unwrap().answer, None);
    }

    #[test]
    fn removing_leaves_a_later_request_alone() {
        let directory = TempDir::new().unwrap();
        let store = PendingStore::new(directory.path());
        let earlier = request("clean");
        let mut later = request("clean");
        later.asked_at = at("2026-11-29T12:00:00Z");
        store.post(&later).unwrap();
        store.remove(&earlier).unwrap();
        assert_eq!(store.read(&later.rule).unwrap(), Some(later));
    }
}
