//! Paths written in the config, and `~` expansion.

use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use super::de::string_value;

/// A path as written in the config: absolute, or relative to the home
/// directory with a leading `~`.
///
/// Relative paths are rejected at load time because a rule has no meaningful
/// "current directory" when a scheduler runs it. The path is kept as written;
/// call [`ConfigPath::expand`] to resolve `~`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ConfigPath(String);

/// Why a string is not an acceptable config path.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("expected an absolute path or one starting with `~/`, found `{0}`")]
pub struct ConfigPathError(String);

/// `~` could not be expanded because the home directory is not known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("cannot expand `~`: the home directory is unknown")]
pub struct HomeUnknown;

impl ConfigPath {
    /// The path as written in the config.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The path with a leading `~` replaced by `home`.
    pub fn expand(&self, home: Option<&Path>) -> Result<PathBuf, HomeUnknown> {
        expand_tilde(&self.0, home)
    }
}

impl FromStr for ConfigPath {
    type Err = ConfigPathError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if text.starts_with('/') || text == "~" || text.starts_with("~/") {
            Ok(Self(text.to_owned()))
        } else {
            Err(ConfigPathError(text.to_owned()))
        }
    }
}

impl fmt::Display for ConfigPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

string_value!(
    ConfigPath,
    expecting = "a path like `~/code` or `/var/tmp`",
    schema = {
        "type": "string",
        "description": "An absolute path, or a path under the home directory starting with `~/`.",
        "pattern": "^(/|~$|~/)",
        "examples": ["~/code", "/var/tmp"],
    },
);

/// A path inside an item: relative, made of plain names only.
///
/// No leading `/` or `~`, and no `.` or `..` parts, so it can never point
/// outside the directory it is joined to.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RelativePath(String);

/// Why a string is not an acceptable relative path.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("expected a path inside the item like `target` or `build/out`, found `{0}`")]
pub struct RelativePathError(String);

impl RelativePath {
    /// The path as written in the config.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for RelativePath {
    type Err = RelativePathError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let plain = |part: &str| !part.is_empty() && part != "." && part != ".." && part != "~";
        if !text.is_empty() && text.split('/').all(plain) {
            Ok(Self(text.to_owned()))
        } else {
            Err(RelativePathError(text.to_owned()))
        }
    }
}

impl fmt::Display for RelativePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

string_value!(
    RelativePath,
    expecting = "a path inside the item like `target`",
    schema = {
        "type": "string",
        "description": "A path inside the item: relative, with no `.` or `..` parts.",
        "pattern": "^(?!~(/|$))(?!\\.{1,2}(/|$))[^/]+(/(?!\\.{1,2}(/|$))[^/]+)*$",
        "examples": ["target", "build/out"],
    },
);

/// The name of one directory entry: a file or directory name, not a path.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntryName(String);

/// Why a string is not an acceptable entry name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("expected the name of a file or directory like `Cargo.toml`, found `{0}`")]
pub struct EntryNameError(String);

impl EntryName {
    /// The name as written in the config.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for EntryName {
    type Err = EntryNameError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        if text.is_empty()
            || text == "."
            || text == ".."
            || text.contains('/')
            || text.contains('\0')
        {
            Err(EntryNameError(text.to_owned()))
        } else {
            Ok(Self(text.to_owned()))
        }
    }
}

impl fmt::Display for EntryName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

string_value!(
    EntryName,
    expecting = "the name of a file or directory like `Cargo.toml`",
    schema = {
        "type": "string",
        "description": "The name of a file or directory, without any `/`.",
        "pattern": "^(?!\\.{1,2}$)[^/]+$",
        "examples": ["Cargo.toml", "package.json", ".git"],
    },
);

/// Expands a leading `~` or `~/` to `home`; anything else is returned as is.
///
/// This is the only expansion Nap performs: no `~user`, no `$VAR`, no globs.
/// It applies to path fields and to every element of an `exec` command.
pub fn expand_tilde(text: &str, home: Option<&Path>) -> Result<PathBuf, HomeUnknown> {
    if text == "~" {
        return home.map(Path::to_path_buf).ok_or(HomeUnknown);
    }
    match text.strip_prefix("~/") {
        Some(rest) => home.map(|home| home.join(rest)).ok_or(HomeUnknown),
        None => Ok(PathBuf::from(text)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::test_util::{reject, round_trip};

    #[test]
    fn accepts_absolute_and_home_relative_paths() {
        for path in ["/", "/var/tmp", "~", "~/code", "~/with space/and ünïcode"] {
            let parsed: ConfigPath = path.parse().unwrap();
            assert_eq!(parsed.as_str(), path);
            round_trip(&parsed);
        }
    }

    #[test]
    fn rejects_relative_paths() {
        for bad in ["", "code", "./code", "../up", "~alice/code", "$HOME/code"] {
            assert_eq!(
                reject::<ConfigPath>(&format!("{bad:?}")),
                format!("expected an absolute path or one starting with `~/`, found `{bad}`"),
            );
        }
    }

    #[test]
    fn rejects_non_strings() {
        assert_eq!(
            reject::<ConfigPath>("true"),
            "invalid type: boolean `true`, expected a path like `~/code` or `/var/tmp`"
        );
    }

    #[test]
    fn relative_paths_stay_inside_the_item() {
        for path in ["target", "build/out", ".cache", "a b/c", "~x", "..hidden"] {
            let parsed: RelativePath = path.parse().unwrap();
            assert_eq!(parsed.as_str(), path);
            round_trip(&parsed);
        }
        for bad in [
            "",
            ".",
            "..",
            "/target",
            "~/target",
            "~",
            "../target",
            "target/..",
            "a//b",
            "target/",
            "./target",
        ] {
            assert_eq!(
                reject::<RelativePath>(&format!("{bad:?}")),
                format!(
                    "expected a path inside the item like `target` or `build/out`, found `{bad}`"
                ),
            );
        }
    }

    #[test]
    fn entry_names_are_single_names() {
        for name in ["Cargo.toml", "package.json", ".git", "with space", "..."] {
            round_trip(&name.parse::<EntryName>().unwrap());
        }
        for bad in ["", ".", "..", "src/main.rs", "/Cargo.toml", "dir/"] {
            assert_eq!(
                reject::<EntryName>(&format!("{bad:?}")),
                format!(
                    "expected the name of a file or directory like `Cargo.toml`, found `{bad}`"
                ),
            );
        }
    }

    #[test]
    fn expands_only_a_leading_tilde() {
        let home = Some(Path::new("/home/nap"));
        assert_eq!(expand_tilde("~", home), Ok(PathBuf::from("/home/nap")));
        assert_eq!(
            expand_tilde("~/code", home),
            Ok(PathBuf::from("/home/nap/code"))
        );
        assert_eq!(expand_tilde("/etc", home), Ok(PathBuf::from("/etc")));
        assert_eq!(expand_tilde("a/~/b", home), Ok(PathBuf::from("a/~/b")));
        assert_eq!(expand_tilde("~alice", home), Ok(PathBuf::from("~alice")));
        assert_eq!(
            expand_tilde("--dir=~/x", home),
            Ok(PathBuf::from("--dir=~/x"))
        );
    }

    #[test]
    fn expansion_needs_a_home_only_when_there_is_a_tilde() {
        assert_eq!(expand_tilde("/etc", None), Ok(PathBuf::from("/etc")));
        assert_eq!(expand_tilde("~/code", None), Err(HomeUnknown));
        assert_eq!(expand_tilde("~", None), Err(HomeUnknown));
    }
}
