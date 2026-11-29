//! Commands as argv arrays.

use std::ffi::OsString;
use std::fmt;
use std::path::Path;

use serde::de::{self, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

use super::path::{HomeUnknown, expand_tilde};

/// A command to run: the program followed by its arguments.
///
/// Always an array, never a shell string. Nap starts the program directly, so
/// there is no word splitting, globbing, piping or variable expansion. The
/// one convenience is that a leading `~/` in any element expands to the home
/// directory (see [`Argv::expand`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct Argv(Vec<String>);

/// Why a list of strings is not an acceptable command.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ArgvError {
    /// The array has no elements.
    #[error("expected a command like `[\"cargo\", \"clean\"]`, found an empty array")]
    Empty,
    /// The first element, the program to run, is an empty string.
    #[error(
        "expected the program to run as the first element of the command, found an empty string"
    )]
    EmptyProgram,
    /// An element contains a NUL byte, which no program can receive.
    #[error("expected command arguments without NUL bytes, found one in argument {index}")]
    Nul {
        /// Zero-based position of the offending element.
        index: usize,
    },
}

impl Argv {
    /// Builds a command from its elements, program first.
    pub fn new(elements: Vec<String>) -> Result<Self, ArgvError> {
        match elements.first() {
            None => return Err(ArgvError::Empty),
            Some(program) if program.is_empty() => return Err(ArgvError::EmptyProgram),
            Some(_) => {}
        }
        if let Some(index) = elements.iter().position(|element| element.contains('\0')) {
            return Err(ArgvError::Nul { index });
        }
        Ok(Self(elements))
    }

    /// The program to run, as written in the config.
    pub fn program(&self) -> &str {
        // `Argv::new` is the only constructor and rejects an empty list, so
        // the fallback is unreachable; it avoids a panic path all the same.
        self.0.first().map(String::as_str).unwrap_or_default()
    }

    /// The arguments after the program, as written in the config.
    pub fn args(&self) -> &[String] {
        self.0.get(1..).unwrap_or_default()
    }

    /// Every element, program first, with a leading `~` or `~/` expanded.
    pub fn expand(&self, home: Option<&Path>) -> Result<Vec<OsString>, HomeUnknown> {
        self.0
            .iter()
            .map(|element| expand_tilde(element, home).map(OsString::from))
            .collect()
    }
}

impl<'de> Deserialize<'de> for Argv {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ArgvVisitor;

        impl<'de> Visitor<'de> for ArgvVisitor {
            type Value = Argv;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a command as an array of strings like `[\"cargo\", \"clean\"]`")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Argv, E> {
                Err(E::custom(format_args!(
                    "expected a command as an array of strings like `[\"cargo\", \"clean\"]`, \
                     found the string `{value}` (Nap does not run commands through a shell)"
                )))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Argv, A::Error> {
                let mut elements = Vec::with_capacity(seq.size_hint().unwrap_or(0));
                while let Some(element) = seq.next_element::<String>()? {
                    elements.push(element);
                }
                Argv::new(elements).map_err(de::Error::custom)
            }
        }

        deserializer.deserialize_seq(ArgvVisitor)
    }
}

impl schemars::JsonSchema for Argv {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        std::borrow::Cow::Borrowed("Argv")
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "type": "array",
            "description": "A command as an array: the program, then its arguments. Not run through a shell; a leading `~/` in any element expands to the home directory.",
            "items": { "type": "string" },
            "minItems": 1,
            "examples": [["cargo", "sweep", "--time", "14", "-r", "~/code"]],
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::manifest::test_util::{accept, reject, round_trip};

    #[test]
    fn splits_program_and_arguments() {
        let argv: Argv = accept(r#"["cargo", "sweep", "--time", "14"]"#);
        assert_eq!(argv.program(), "cargo");
        assert_eq!(argv.args(), ["sweep", "--time", "14"]);
        round_trip(&argv);

        let alone: Argv = accept(r#"["true"]"#);
        assert_eq!(alone.program(), "true");
        assert!(alone.args().is_empty());
        round_trip(&alone);
    }

    #[test]
    fn expands_tilde_in_every_element() {
        let argv: Argv = accept(r#"["~/bin/tool", "-r", "~/code", "~", "a~/b", "$HOME"]"#);
        let expanded = argv.expand(Some(Path::new("/home/nap"))).unwrap();
        assert_eq!(
            expanded,
            [
                "/home/nap/bin/tool",
                "-r",
                "/home/nap/code",
                "/home/nap",
                "a~/b",
                "$HOME"
            ]
        );
        assert_eq!(argv.expand(None), Err(HomeUnknown));
    }

    #[test]
    fn rejects_shell_strings() {
        assert_eq!(
            reject::<Argv>(r#""cargo clean""#),
            "expected a command as an array of strings like `[\"cargo\", \"clean\"]`, found the string `cargo clean` (Nap does not run commands through a shell)"
        );
    }

    #[test]
    fn rejects_empty_commands() {
        assert_eq!(
            reject::<Argv>("[]"),
            "expected a command like `[\"cargo\", \"clean\"]`, found an empty array"
        );
        assert_eq!(
            reject::<Argv>(r#"["", "clean"]"#),
            "expected the program to run as the first element of the command, found an empty string"
        );
    }

    #[test]
    fn rejects_non_string_elements_and_nul() {
        assert_eq!(
            reject::<Argv>(r#"["sleep", 5]"#),
            "invalid type: integer `5`, expected a string"
        );
        assert_eq!(
            reject::<Argv>(r#"["echo", "a\u0000b"]"#),
            "expected command arguments without NUL bytes, found one in argument 1"
        );
        assert_eq!(
            reject::<Argv>("5"),
            "invalid type: integer `5`, expected a command as an array of strings like `[\"cargo\", \"clean\"]`"
        );
    }
}
