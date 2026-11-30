//! Where Nap's own files are: the config, the run history, and the daemon's
//! lock and log.
//!
//! Every file name is written here and nowhere else. The locations follow
//! the XDG base directories on macOS and Linux alike:
//!
//! | File        | Location                                                        |
//! | ----------- | --------------------------------------------------------------- |
//! | config      | the override, else `<config home>/nap/nap.toml`                 |
//! | history     | `<state home>/nap/history.jsonl`                                |
//! | daemon lock | `<state home>/nap/daemon.lock`                                  |
//! | daemon log  | `<state home>/nap/daemon.log`                                   |
//! | requests    | `<state home>/nap/pending/<rule>.json`                          |

use std::path::{Path, PathBuf};

use crate::env::Env;

/// Nap's files, located from an [`Env`] and an optional config override.
///
/// Nothing is resolved up front: a command that needs no file works even
/// when no home directory is known.
#[derive(Debug, Clone)]
pub struct Files<'a> {
    env: &'a Env,
    config_override: Option<PathBuf>,
}

/// A file Nap needs cannot be located.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FilesError {
    #[error(
        "cannot locate the config file: the home directory is unknown; pass `--config PATH` or set `NAP_CONFIG`"
    )]
    Config,
    #[error("cannot locate {0}: the home directory is unknown; set `XDG_STATE_HOME`")]
    State(&'static str),
}

impl<'a> Files<'a> {
    /// `config_override` comes from `--config` or `NAP_CONFIG`; an empty one
    /// counts as none.
    pub fn new(env: &'a Env, config_override: Option<PathBuf>) -> Self {
        Self {
            env,
            config_override: config_override.filter(|path| !path.as_os_str().is_empty()),
        }
    }

    /// The config file named explicitly, if any, as given.
    pub fn config_override(&self) -> Option<&Path> {
        self.config_override.as_deref()
    }

    /// The config file: the override, else `<config home>/nap/nap.toml`.
    pub fn config(&self) -> Result<PathBuf, FilesError> {
        if let Some(path) = &self.config_override {
            return Ok(path.clone());
        }
        let config_home = self.env.config_home().ok_or(FilesError::Config)?;
        Ok(config_home.join("nap").join("nap.toml"))
    }

    /// The run history.
    pub fn history(&self) -> Result<PathBuf, FilesError> {
        self.state_file("history.jsonl", "the run history")
    }

    /// The lock that keeps a second daemon from starting.
    pub fn daemon_lock(&self) -> Result<PathBuf, FilesError> {
        self.state_file("daemon.lock", "the daemon lock")
    }

    /// The log the service unit points the daemon at.
    pub fn daemon_log(&self) -> Result<PathBuf, FilesError> {
        self.state_file("daemon.log", "the daemon log")
    }

    /// The directory of requests for confirmation, one file per rule.
    pub fn pending(&self) -> Result<PathBuf, FilesError> {
        self.state_file("pending", "the requests for confirmation")
    }

    fn state_file(&self, name: &str, what: &'static str) -> Result<PathBuf, FilesError> {
        let state_home = self.env.state_home().ok_or(FilesError::State(what))?;
        Ok(state_home.join("nap").join(name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> Env {
        Env::default().with_home("/home/nap")
    }

    #[test]
    fn the_config_is_under_the_config_home() {
        let env = home();
        assert_eq!(
            Files::new(&env, None).config(),
            Ok(PathBuf::from("/home/nap/.config/nap/nap.toml"))
        );
        let env = home().with_xdg_config_home("/xdg");
        assert_eq!(
            Files::new(&env, None).config(),
            Ok(PathBuf::from("/xdg/nap/nap.toml"))
        );
    }

    #[test]
    fn an_explicit_config_wins_and_an_empty_one_is_none() {
        let env = home().with_xdg_config_home("/xdg");
        let files = Files::new(&env, Some(PathBuf::from("mine.toml")));
        assert_eq!(files.config(), Ok(PathBuf::from("mine.toml")));
        assert_eq!(files.config_override(), Some(Path::new("mine.toml")));

        let files = Files::new(&env, Some(PathBuf::new()));
        assert_eq!(files.config(), Ok(PathBuf::from("/xdg/nap/nap.toml")));
        assert_eq!(files.config_override(), None);
    }

    #[test]
    fn state_files_share_one_directory() {
        let env = home().with_xdg_state_home("/state");
        let files = Files::new(&env, None);
        assert_eq!(
            files.history(),
            Ok(PathBuf::from("/state/nap/history.jsonl"))
        );
        assert_eq!(
            files.daemon_lock(),
            Ok(PathBuf::from("/state/nap/daemon.lock"))
        );
        assert_eq!(
            files.daemon_log(),
            Ok(PathBuf::from("/state/nap/daemon.log"))
        );
        assert_eq!(files.pending(), Ok(PathBuf::from("/state/nap/pending")));

        let env = home();
        assert_eq!(
            Files::new(&env, None).history(),
            Ok(PathBuf::from("/home/nap/.local/state/nap/history.jsonl"))
        );
    }

    #[test]
    fn without_a_home_nothing_can_be_located() {
        let env = Env::default();
        let files = Files::new(&env, None);
        assert_eq!(
            files.config().unwrap_err().to_string(),
            "cannot locate the config file: the home directory is unknown; pass `--config PATH` or set `NAP_CONFIG`"
        );
        assert_eq!(
            files.history().unwrap_err().to_string(),
            "cannot locate the run history: the home directory is unknown; set `XDG_STATE_HOME`"
        );
        assert_eq!(
            files.daemon_lock().unwrap_err().to_string(),
            "cannot locate the daemon lock: the home directory is unknown; set `XDG_STATE_HOME`"
        );
    }
}
