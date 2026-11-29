//! What Nap reads from the process environment.
//!
//! The environment is read once, in `main`, into an [`Env`]. Everything
//! else takes an `Env` instead of calling `std::env`, so tests can make up
//! their own and nothing reads global state behind the caller's back.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// The parts of the process environment Nap reads.
#[derive(Debug, Clone, Default)]
pub struct Env {
    home: Option<PathBuf>,
    path: Option<OsString>,
    xdg_config_home: Option<PathBuf>,
    xdg_state_home: Option<PathBuf>,
    no_color: bool,
}

impl Env {
    /// Reads the environment of this process. Variables that are set but
    /// empty count as unset.
    pub fn from_process() -> Self {
        let non_empty = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
        Self {
            home: std::env::home_dir().filter(|home| !home.as_os_str().is_empty()),
            path: non_empty("PATH"),
            xdg_config_home: non_empty("XDG_CONFIG_HOME").map(PathBuf::from),
            xdg_state_home: non_empty("XDG_STATE_HOME").map(PathBuf::from),
            no_color: non_empty("NO_COLOR").is_some(),
        }
    }

    /// The user's home directory.
    pub fn home(&self) -> Option<&Path> {
        self.home.as_deref()
    }

    /// `PATH`, where programs are looked up.
    pub fn path(&self) -> Option<&OsStr> {
        self.path.as_deref()
    }

    /// Whether `NO_COLOR` asks for output without colour.
    pub fn no_color(&self) -> bool {
        self.no_color
    }

    /// The base directory for configuration: `$XDG_CONFIG_HOME`, else
    /// `~/.config`. `None` when neither is known.
    pub fn config_home(&self) -> Option<PathBuf> {
        self.xdg_base(self.xdg_config_home.as_deref(), ".config")
    }

    /// The base directory for state: `$XDG_STATE_HOME`, else
    /// `~/.local/state`. `None` when neither is known.
    pub fn state_home(&self) -> Option<PathBuf> {
        self.xdg_base(self.xdg_state_home.as_deref(), ".local/state")
    }

    /// The variables a service unit must set so that the daemon it starts
    /// sees what this process sees: `PATH` and the XDG base directories, each
    /// only when set. A value that is not valid Unicode is left out, because
    /// it cannot be written to a unit file.
    pub fn for_service(&self) -> BTreeMap<String, String> {
        let variables = [
            ("PATH", self.path.as_deref()),
            (
                "XDG_CONFIG_HOME",
                self.xdg_config_home.as_deref().map(Path::as_os_str),
            ),
            (
                "XDG_STATE_HOME",
                self.xdg_state_home.as_deref().map(Path::as_os_str),
            ),
        ];
        variables
            .into_iter()
            .filter_map(|(name, value)| Some((name.to_owned(), value?.to_str()?.to_owned())))
            .collect()
    }

    /// An XDG base directory: the variable when it is absolute, else
    /// `default` under the home directory. The XDG spec says a relative
    /// value is invalid and must be ignored.
    fn xdg_base(&self, variable: Option<&Path>, default: &str) -> Option<PathBuf> {
        match variable.filter(|dir| dir.is_absolute()) {
            Some(dir) => Some(dir.to_path_buf()),
            None => self.home.as_ref().map(|home| home.join(default)),
        }
    }
}

#[cfg(test)]
impl Env {
    pub fn with_home(mut self, home: &str) -> Self {
        self.home = Some(PathBuf::from(home));
        self
    }

    pub fn with_path(mut self, path: &str) -> Self {
        self.path = Some(OsString::from(path));
        self
    }

    pub fn with_xdg_config_home(mut self, dir: &str) -> Self {
        self.xdg_config_home = Some(PathBuf::from(dir));
        self
    }

    pub fn with_xdg_state_home(mut self, dir: &str) -> Self {
        self.xdg_state_home = Some(PathBuf::from(dir));
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_home_is_xdg_or_dot_config() {
        let home = Env::default().with_home("/home/nap");
        assert_eq!(
            home.clone().with_xdg_config_home("/xdg").config_home(),
            Some(PathBuf::from("/xdg"))
        );
        assert_eq!(home.config_home(), Some(PathBuf::from("/home/nap/.config")));
        assert_eq!(Env::default().config_home(), None);
    }

    #[test]
    fn state_home_is_xdg_or_dot_local_state() {
        let home = Env::default().with_home("/home/nap");
        assert_eq!(
            home.clone().with_xdg_state_home("/state").state_home(),
            Some(PathBuf::from("/state"))
        );
        assert_eq!(
            home.state_home(),
            Some(PathBuf::from("/home/nap/.local/state"))
        );
        assert_eq!(Env::default().state_home(), None);
    }

    #[test]
    fn a_relative_xdg_directory_is_ignored() {
        let env = Env::default()
            .with_home("/home/nap")
            .with_xdg_config_home("relative/config")
            .with_xdg_state_home("relative/state");
        assert_eq!(env.config_home(), Some(PathBuf::from("/home/nap/.config")));
        assert_eq!(
            env.state_home(),
            Some(PathBuf::from("/home/nap/.local/state"))
        );
    }

    #[test]
    fn a_relative_xdg_directory_is_ignored_even_without_a_home() {
        let env = Env::default().with_xdg_config_home("relative");
        assert_eq!(env.config_home(), None);
    }

    #[test]
    fn a_service_gets_the_variables_that_are_set() {
        let env = Env::default()
            .with_home("/home/nap")
            .with_path("/usr/bin:/bin")
            .with_xdg_state_home("/state");
        let expected = BTreeMap::from([
            ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
            ("XDG_STATE_HOME".to_owned(), "/state".to_owned()),
        ]);
        assert_eq!(env.for_service(), expected);
        assert!(Env::default().for_service().is_empty());
    }
}
