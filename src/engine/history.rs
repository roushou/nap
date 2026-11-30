//! The run history: one record per run, appended to a JSON Lines file.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::manifest::RuleName;

/// One past run of a rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRecord {
    /// The rule that ran.
    pub rule: RuleName,
    /// When the run started.
    pub started_at: Timestamp,
    /// How long the run took.
    #[serde(rename = "duration_ms", with = "milliseconds")]
    pub duration: Duration,
    /// Why the rule ran.
    pub reason: RunReason,
    /// How the run ended.
    pub result: RunResult,
    /// For a rule with `for-each`: what happened in each item the action
    /// ran in, in order. Absent for other rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<ItemRecord>>,
}

/// What happened in one item of a `for-each` run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemRecord {
    /// The item: the directory the action ran in.
    pub path: String,
    /// How long the action took there.
    #[serde(rename = "duration_ms", with = "milliseconds")]
    pub duration: Duration,
    /// How the action ended there.
    pub result: RunResult,
}

/// Why a rule ran.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunReason {
    /// Someone asked for it with `nap run <rule>`.
    Manual,
    /// Its `every` interval had passed.
    Every,
    /// Its `at` time of day had come.
    At,
    /// Something changed under one of its `watch` paths.
    Watch,
    /// The scheduler started, which is what its `login` trigger waits for.
    Login,
}

impl RunReason {
    /// The reason in one word: the trigger's key in the config, or `manual`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Every => "every",
            Self::At => "at",
            Self::Watch => "watch",
            Self::Login => "login",
        }
    }
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum RunResult {
    /// The command exited with code zero, or the notification was shown.
    Success,
    /// The command exited with a non-zero code.
    Failed {
        /// The command's exit code.
        exit_code: i32,
    },
    /// The command was killed by a signal that Nap did not send.
    Signaled {
        /// The signal number.
        signal: i32,
    },
    /// The command ran past its timeout and Nap stopped it.
    TimedOut {
        /// The timeout it ran past.
        #[serde(rename = "timeout_ms", with = "milliseconds")]
        timeout: Duration,
    },
    /// Nap was asked to stop while the command was running.
    Interrupted,
    /// The action could not be carried out at all.
    Error {
        /// What went wrong.
        message: String,
    },
    /// The action failed in some of the items of a `for-each` run. Which
    /// ones is in the record's `items`.
    ItemsFailed {
        /// How many items the action did not succeed in.
        failed: usize,
    },
    /// The rule asked for confirmation and someone answered no. Nothing
    /// was done.
    Declined,
    /// The rule asked for confirmation and nobody answered in time.
    /// Nothing was done.
    Unanswered,
    /// Nothing was done, because this was a dry run. Never stored.
    DryRun,
}

impl RunResult {
    /// Whether the run did what the rule asked.
    pub fn is_success(&self) -> bool {
        matches!(self, Self::Success)
    }
}

/// Durations are stored as whole milliseconds.
mod milliseconds {
    use std::time::Duration;

    use serde::{Deserialize, Deserializer, Serializer};

    pub(super) fn serialize<S: Serializer>(
        duration: &Duration,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Duration, D::Error> {
        u64::deserialize(deserializer).map(Duration::from_millis)
    }
}

/// Where the run history is kept.
pub trait HistoryStore {
    /// Adds a record at the end of the history.
    fn append(&mut self, record: &RunRecord) -> Result<(), HistoryError>;

    /// Reads the whole history, oldest record first.
    fn read(&self) -> Result<ReadHistory, HistoryError>;
}

/// A history as read back from a store.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadHistory {
    /// The records, oldest first.
    pub records: Vec<RunRecord>,
    /// One-based numbers of the lines that could not be understood and were
    /// skipped, for example a line cut short by a crash.
    pub malformed_lines: Vec<usize>,
}

/// The history could not be read or written.
#[derive(Debug, thiserror::Error)]
pub enum HistoryError {
    /// The history file could not be written.
    #[error("cannot record the run in `{}`", path.display())]
    Write {
        /// The history file.
        path: PathBuf,
        /// What went wrong.
        #[source]
        source: io::Error,
    },
    /// The history file could not be read.
    #[error("cannot read the history in `{}`", path.display())]
    Read {
        /// The history file.
        path: PathBuf,
        /// What went wrong.
        #[source]
        source: io::Error,
    },
}

/// A history kept as an append-only JSON Lines file: one record per line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonlHistory {
    path: PathBuf,
}

impl JsonlHistory {
    /// A history stored in the file at `path`, which need not exist yet.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// The history file.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl HistoryStore for JsonlHistory {
    fn append(&mut self, record: &RunRecord) -> Result<(), HistoryError> {
        let write_error = |source| HistoryError::Write {
            path: self.path.clone(),
            source,
        };

        let mut line = serde_json::to_string(record).map_err(|error| write_error(error.into()))?;
        line.push('\n');

        if let Some(directory) = self.path.parent() {
            fs::create_dir_all(directory).map_err(write_error)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(write_error)?;
        // One `write` of a whole line to a file opened for appending, so two
        // runs finishing at once cannot interleave their records.
        file.write_all(line.as_bytes()).map_err(write_error)
    }

    fn read(&self) -> Result<ReadHistory, HistoryError> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(ReadHistory::default());
            }
            Err(source) => {
                return Err(HistoryError::Read {
                    path: self.path.clone(),
                    source,
                });
            }
        };

        let mut history = ReadHistory::default();
        for (index, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str(line) {
                Ok(record) => history.records.push(record),
                Err(_) => history.malformed_lines.push(index + 1),
            }
        }
        Ok(history)
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    fn record(rule: &str, result: RunResult) -> RunRecord {
        RunRecord {
            rule: rule.parse().unwrap(),
            started_at: "2026-11-28T18:22:03.250Z".parse().unwrap(),
            duration: Duration::from_millis(1234),
            reason: RunReason::Manual,
            result,
            items: None,
        }
    }

    fn every_result() -> Vec<RunResult> {
        vec![
            RunResult::Success,
            RunResult::Failed { exit_code: 2 },
            RunResult::Signaled { signal: 9 },
            RunResult::TimedOut {
                timeout: Duration::from_secs(1800),
            },
            RunResult::Interrupted,
            RunResult::Error {
                message: "cannot start `cargo`: No such file or directory".into(),
            },
            RunResult::Declined,
            RunResult::Unanswered,
        ]
    }

    #[test]
    fn the_file_format_is_stable() {
        let lines: Vec<String> = every_result()
            .into_iter()
            .map(|result| serde_json::to_string(&record("reclaim-rust-targets", result)).unwrap())
            .collect();
        insta::assert_snapshot!(lines.join("\n"));
    }

    fn for_each_record() -> RunRecord {
        let item = |path: &str, millis, result| ItemRecord {
            path: path.to_owned(),
            duration: Duration::from_millis(millis),
            result,
        };
        RunRecord {
            items: Some(vec![
                item("/home/nap/code/big", 900, RunResult::Success),
                item(
                    "/home/nap/code/broken",
                    30,
                    RunResult::Failed { exit_code: 101 },
                ),
            ]),
            ..record("reclaim-rust-targets", RunResult::ItemsFailed { failed: 1 })
        }
    }

    #[test]
    fn a_for_each_run_stores_its_items_and_round_trips() {
        let record = for_each_record();
        let line = serde_json::to_string(&record).unwrap();
        insta::assert_snapshot!(line);
        assert_eq!(serde_json::from_str::<RunRecord>(&line).unwrap(), record);
    }

    #[test]
    fn records_round_trip_through_a_file() {
        let directory = TempDir::new().unwrap();
        let mut history = JsonlHistory::new(directory.path().join("history.jsonl"));
        let records: Vec<RunRecord> = every_result()
            .into_iter()
            .map(|result| record("some-rule", result))
            .collect();
        for record in &records {
            history.append(record).unwrap();
        }
        assert_eq!(
            history.read().unwrap(),
            ReadHistory {
                records,
                malformed_lines: vec![]
            }
        );
    }

    #[test]
    fn a_missing_file_is_an_empty_history() {
        let directory = TempDir::new().unwrap();
        let history = JsonlHistory::new(directory.path().join("nope/history.jsonl"));
        assert_eq!(history.read().unwrap(), ReadHistory::default());
    }

    #[test]
    fn appending_creates_missing_directories() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("state/nap/history.jsonl");
        let mut history = JsonlHistory::new(&path);
        history.append(&record("a", RunResult::Success)).unwrap();
        history.append(&record("b", RunResult::Success)).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap().lines().count(), 2);
        assert_eq!(history.path(), path);
    }

    #[test]
    fn malformed_lines_are_skipped_and_reported() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("history.jsonl");
        let good = serde_json::to_string(&record("a", RunResult::Success)).unwrap();
        let cut_short = &good[..good.len() / 2];
        fs::write(
            &path,
            format!("{good}\nnot json\n\n{good}\n{{\"rule\":\"a\"}}\n{cut_short}"),
        )
        .unwrap();

        let history = JsonlHistory::new(&path).read().unwrap();
        assert_eq!(history.records.len(), 2);
        assert_eq!(history.malformed_lines, [2, 5, 6]);
    }

    #[test]
    fn errors_name_the_file() {
        let directory = TempDir::new().unwrap();
        // A directory where the file should be: neither readable nor writable
        // as a file.
        let mut history = JsonlHistory::new(directory.path());
        let shown = directory.path().display();

        let error = history
            .append(&record("a", RunResult::Success))
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("cannot record the run in `{shown}`")
        );
        let error = history.read().unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("cannot read the history in `{shown}`")
        );
    }

    #[test]
    fn reasons_are_stored_under_the_word_they_display_as() {
        for reason in [
            RunReason::Manual,
            RunReason::Every,
            RunReason::At,
            RunReason::Watch,
            RunReason::Login,
        ] {
            assert_eq!(serde_json::to_value(reason).unwrap(), reason.as_str());
        }
    }

    #[test]
    fn only_success_counts_as_success() {
        let successes: Vec<bool> = every_result().iter().map(RunResult::is_success).collect();
        assert_eq!(
            successes,
            [true, false, false, false, false, false, false, false]
        );
        assert!(!RunResult::DryRun.is_success());
    }
}
