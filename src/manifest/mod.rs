//! Nap's configuration: the TOML types, the loader, and the JSON Schema.
//!
//! Rules are hand-written in a TOML file and deserialized straight into the
//! types in this crate. Everything with a unit or a meaning (durations, times
//! of day, paths, rule names, commands) is parsed into its own type while
//! loading, so a [`Config`](rule::Config) that exists is a config that is well-formed.
//!
//! This crate does no I/O beyond reading the config file. Checks that depend
//! on the machine (does this path exist, is this program on `PATH`) live with
//! the caller and report through [`LoadedConfig::error_at`].

mod action;
mod argv;
mod condition;
mod de;
mod diagnostic;
mod duration;
mod for_each;
mod load;
mod name;
mod path;
mod rule;
mod schema;
mod size;
mod span;
mod time_of_day;
mod trigger;

pub use action::{Action, ExecAction, NotifyAction};
pub use condition::{Comparison, PowerSource, When};
pub use diagnostic::ConfigDiagnostic;
pub use duration::Age;
pub use for_each::{First, ForEach, Where};
pub use load::{LoadError, LoadedConfig, load_file};
pub use name::RuleName;
pub use path::{HomeUnknown, expand_tilde};
pub use rule::Rule;
pub use schema::schema;
pub use size::Bytes;
pub use span::KeyPath;
pub use time_of_day::TimeOfDay;
pub use trigger::Trigger;

/// For other layers' tests, which build rules from TOML text.
#[cfg(test)]
pub use load::load_str;

#[cfg(test)]
mod test_util;

#[cfg(test)]
mod fixtures;
