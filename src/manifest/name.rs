//! Names: rule names and environment variable names.

use std::fmt;
use std::str::FromStr;

use super::de::string_value;

/// The unique name of a rule, used by `nap run <rule>` and in the history.
///
/// Letters, digits, `-` and `_`, starting with a letter or digit, at most
/// [`RuleName::MAX_LEN`] bytes. The restriction keeps names safe to use
/// unquoted on a command line and inside file names.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RuleName(String);

/// Why a string is not an acceptable rule name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RuleNameError {
    /// The name is empty or contains a character that is not allowed.
    #[error(
        "expected a rule name made of letters, digits, `-` and `_`, starting with a letter or digit, found `{0}`"
    )]
    Invalid(String),
    /// The name is longer than [`RuleName::MAX_LEN`].
    #[error("expected a rule name of at most {max} characters, found one of {len}", max = RuleName::MAX_LEN)]
    TooLong {
        /// Length of the rejected name.
        len: usize,
    },
}

impl RuleName {
    /// Longest allowed rule name, in bytes.
    pub const MAX_LEN: usize = 64;

    /// The name as written in the config.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for RuleName {
    type Err = RuleNameError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let starts_well = text.starts_with(|c: char| c.is_ascii_alphanumeric());
        let all_allowed = text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !starts_well || !all_allowed {
            return Err(RuleNameError::Invalid(text.to_owned()));
        }
        if text.len() > Self::MAX_LEN {
            return Err(RuleNameError::TooLong { len: text.len() });
        }
        Ok(Self(text.to_owned()))
    }
}

impl fmt::Display for RuleName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

string_value!(
    RuleName,
    expecting = "a rule name like `reclaim-rust-targets`",
    schema = {
        "type": "string",
        "description": "Unique name of the rule: letters, digits, `-` and `_`, starting with a letter or digit.",
        "pattern": "^[A-Za-z0-9][A-Za-z0-9_-]*$",
        "maxLength": 64,
    },
);

/// The name of an environment variable set for an `exec` action.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EnvName(String);

/// Why a string is not an acceptable environment variable name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "expected an environment variable name made of letters, digits and `_`, not starting with a digit, found `{0}`"
)]
pub struct EnvNameError(String);

impl EnvName {
    /// The variable name.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for EnvName {
    type Err = EnvNameError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let starts_well = text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_');
        let all_allowed = text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if starts_well && all_allowed {
            Ok(Self(text.to_owned()))
        } else {
            Err(EnvNameError(text.to_owned()))
        }
    }
}

impl fmt::Display for EnvName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

string_value!(
    EnvName,
    expecting = "an environment variable name like `CARGO_HOME`",
    schema = {
        "type": "string",
        "pattern": "^[A-Za-z_][A-Za-z0-9_]*$",
    },
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::test_util::{reject, round_trip};

    #[test]
    fn rule_names_round_trip() {
        for name in [
            "reclaim-rust-targets",
            "a",
            "9lives",
            "snake_case",
            "MixedCase-2",
        ] {
            let parsed: RuleName = name.parse().unwrap();
            assert_eq!(parsed.as_str(), name);
            round_trip(&parsed);
        }
    }

    #[test]
    fn rule_names_reject_bad_characters() {
        for bad in [
            "",
            "my rule",
            "-leading-dash",
            "_leading",
            "dots.are.out",
            "café",
            "a/b",
        ] {
            assert_eq!(
                reject::<RuleName>(&format!("{bad:?}")),
                format!(
                    "expected a rule name made of letters, digits, `-` and `_`, starting with a letter or digit, found `{bad}`"
                ),
            );
        }
    }

    #[test]
    fn rule_names_have_a_length_limit() {
        round_trip(&"a".repeat(64).parse::<RuleName>().unwrap());
        assert_eq!(
            reject::<RuleName>(&format!("{:?}", "a".repeat(65))),
            "expected a rule name of at most 64 characters, found one of 65"
        );
    }

    #[test]
    fn rule_names_reject_non_strings() {
        assert_eq!(
            reject::<RuleName>("42"),
            "invalid type: integer `42`, expected a rule name like `reclaim-rust-targets`"
        );
    }

    #[test]
    fn env_names_round_trip() {
        for name in ["PATH", "CARGO_HOME", "_private", "lower_case", "X1"] {
            round_trip(&name.parse::<EnvName>().unwrap());
        }
    }

    #[test]
    fn env_names_reject_bad_characters() {
        for bad in ["", "1ST", "WITH-DASH", "A=B", "WITH SPACE"] {
            assert_eq!(
                reject::<EnvName>(&format!("{bad:?}")),
                format!(
                    "expected an environment variable name made of letters, digits and `_`, not starting with a digit, found `{bad}`"
                ),
            );
        }
    }
}
