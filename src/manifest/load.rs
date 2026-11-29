//! Loading a config from text or from a file.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use miette::NamedSource;
use serde::Deserialize;
use toml::de::DeTable;

use super::action::Action;
use super::diagnostic::{ConfigDiagnostic, ConfigErrors};
use super::rule::Config;
use super::span::{KeyPath, SpanTree};

/// A config that loaded, together with what is needed to point back into the
/// file it came from.
#[derive(Debug, Clone)]
pub struct LoadedConfig {
    config: Config,
    source: Arc<NamedSource<String>>,
    spans: SpanTree,
}

/// Why a config file could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    /// The file could not be read.
    #[error("cannot read config file `{}`", path.display())]
    Read {
        /// The file that was asked for.
        path: PathBuf,
        /// What the operating system said.
        #[source]
        source: std::io::Error,
    },
    /// The file was read but is not a valid config.
    #[error(transparent)]
    Invalid(#[from] ConfigErrors),
}

/// Loads the config file at `path`.
pub fn load_file(path: &Path) -> Result<LoadedConfig, LoadError> {
    let text = std::fs::read_to_string(path).map_err(|source| LoadError::Read {
        path: path.to_owned(),
        source,
    })?;
    Ok(load_str(path.display().to_string(), text)?)
}

/// Loads a config from `text`. `name` is how errors refer to the file.
///
/// Fails on TOML syntax errors, on anything that does not match the config
/// types (unknown keys, unknown triggers, bad durations, …), and on rule
/// names used more than once.
pub fn load_str(
    name: impl Into<String>,
    text: impl Into<String>,
) -> Result<LoadedConfig, ConfigErrors> {
    let name = name.into();
    let source = Arc::new(NamedSource::new(&name, text.into()));
    let fail = |diagnostics| Err(ConfigErrors::new(name.clone(), diagnostics));

    let document = match DeTable::parse(source.inner()) {
        Ok(document) => document,
        Err(error) => {
            let diagnostic = ConfigDiagnostic::new(source.clone(), error.message(), error.span());
            return fail(vec![diagnostic]);
        }
    };
    let spans = SpanTree::new(&document);

    let config = match Config::deserialize(toml::Deserializer::from(document)) {
        Ok(config) => config,
        Err(error) => {
            let message = in_rule(&spans, error.span().as_ref(), &reword(error.message()));
            return fail(vec![ConfigDiagnostic::new(
                source.clone(),
                message,
                error.span(),
            )]);
        }
    };

    let loaded = LoadedConfig {
        config,
        source,
        spans,
    };
    let mut problems = loaded.duplicate_rule_names();
    problems.extend(loaded.misplaced_for_each());
    if !problems.is_empty() {
        problems.sort_by_key(|problem| problem.span().map(|span| span.start));
        return fail(problems);
    }
    Ok(loaded)
}

impl LoadedConfig {
    /// The config itself.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// The config itself, dropping the link back to the file.
    pub fn into_config(self) -> Config {
        self.config
    }

    /// The name of the config file, as it was given to the loader.
    pub fn file(&self) -> &str {
        self.source.name()
    }

    /// Builds an error that points at the value at `path` in the file.
    ///
    /// For checks that run after loading, such as whether a path exists.
    /// When `path` is inside a rule, the message is prefixed with that rule's
    /// name. If nothing is at `path`, the error points at the closest
    /// enclosing table or array that does exist.
    pub fn error_at(&self, path: &KeyPath, message: impl AsRef<str>) -> ConfigDiagnostic {
        let span = self.spans.span(path);
        let message = in_rule(&self.spans, Some(&span), message.as_ref());
        ConfigDiagnostic::new(self.source.clone(), message, Some(span))
    }

    /// A rule with `for-each` runs its action in each item, so the action
    /// must be a command and must not choose a working directory itself.
    fn misplaced_for_each(&self) -> Vec<ConfigDiagnostic> {
        let mut diagnostics = Vec::new();
        for (index, rule) in self.config.rules.iter().enumerate() {
            if rule.for_each.is_none() {
                continue;
            }
            let action = KeyPath::rule(index).key("action");
            match &rule.action {
                Action::Exec(exec) if exec.cwd.is_some() => diagnostics.push(
                    self.error_at(&action.key("cwd"), "`cwd` cannot be set in a rule with `for-each`")
                        .with_help("the action runs in each item's directory; remove `cwd`"),
                ),
                Action::Exec(_) => {}
                Action::Notify(_) => diagnostics.push(
                    self.error_at(&action.key("notify"), "a rule with `for-each` needs an `exec` action, found `notify`")
                        .with_help("`for-each` runs a command in each item; a notification has no item to run in"),
                ),
            }
        }
        diagnostics
    }

    fn duplicate_rule_names(&self) -> Vec<ConfigDiagnostic> {
        let mut first_seen: BTreeMap<&str, usize> = BTreeMap::new();
        let mut diagnostics = Vec::new();
        for (index, rule) in self.config.rules.iter().enumerate() {
            let name = rule.name.as_str();
            let Some(&first) = first_seen.get(name) else {
                first_seen.insert(name, index);
                continue;
            };
            let name_at = |index| self.spans.span(&KeyPath::rule(index).key("name"));
            diagnostics.push(
                ConfigDiagnostic::new(
                    self.source.clone(),
                    format!("rule name `{name}` is used more than once"),
                    Some(name_at(index)),
                )
                .with_label("used again here")
                .with_related(name_at(first), "first used here")
                .with_help("rule names must be unique: `nap run <rule>` and the history refer to rules by name"),
            );
        }
        diagnostics
    }
}

/// Prefixes `message` with the rule that `span` falls in, so the error names
/// the rule even when the offending line does not.
fn in_rule(spans: &SpanTree, span: Option<&Range<usize>>, message: &str) -> String {
    let Some(span) = span else {
        return message.to_owned();
    };
    let Some(rule) = spans.rule_at(span.start) else {
        return message.to_owned();
    };
    match (rule.name, rule.name_span) {
        // The error is about the name itself; the message already quotes it.
        (_, Some(name_span)) if name_span == span => message.to_owned(),
        (Some(name), _) => format!("rule `{name}`: {message}"),
        (None, _) => format!("rule #{}: {message}", rule.index + 1),
    }
}

/// Rewords serde's stock messages into Nap's "expected X, found Y" style and
/// TOML vocabulary. Messages written by this crate pass through unchanged.
fn reword(message: &str) -> String {
    if let Some(rest) = message.strip_prefix("invalid type: ")
        && let Some((found, expected)) = rest.rsplit_once(", expected ")
    {
        let found = match found {
            "map" => "a table",
            "sequence" => "an array",
            other => other,
        };
        return format!("expected {expected}, found {found}");
    }
    if let Some(rest) = message.strip_prefix("unknown field ") {
        return format!("unknown key {rest}");
    }
    if let Some(rest) = message.strip_prefix("missing field ") {
        return format!("missing key {rest}");
    }
    message.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::diagnostic::Location;

    const VALID: &str = r#"[[rule]]
name = "one"
trigger = "manual"
action = { exec = ["true"], cwd = "~/code" }
"#;

    fn errors(text: &str) -> Vec<ConfigDiagnostic> {
        match load_str("nap.toml", text) {
            Ok(loaded) => panic!(
                "config should be rejected, but loaded as {:?}",
                loaded.config()
            ),
            Err(errors) => errors.diagnostics().to_vec(),
        }
    }

    #[test]
    fn loads_a_valid_config() {
        let loaded = load_str("nap.toml", VALID).unwrap();
        assert_eq!(loaded.file(), "nap.toml");
        assert_eq!(loaded.config().rules.len(), 1);
        assert_eq!(loaded.config().rules[0].name.as_str(), "one");
    }

    #[test]
    fn syntax_errors_carry_a_location() {
        let errors = errors("[[rule]]\nname = \n");
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].file(), "nap.toml");
        assert_eq!(errors[0].location(), Some(Location { line: 2, column: 8 }));
    }

    #[test]
    fn type_errors_name_the_rule_and_point_at_the_value() {
        let text = VALID.replace("\"manual\"", "{ every = \"6 fortnights\" }");
        let errors = errors(&text);
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors[0].message(),
            "rule `one`: expected a duration like `6h` or `1h 30m`, found `6 fortnights`"
        );
        assert_eq!(&text[errors[0].span().unwrap()], "\"6 fortnights\"");
        assert_eq!(
            errors[0].location(),
            Some(Location {
                line: 3,
                column: 21
            })
        );
    }

    #[test]
    fn errors_in_an_unnamed_rule_use_its_position() {
        let text = format!("{VALID}\n[[rule]]\ntrigger = \"sometimes\"\n");
        let errors = errors(&text);
        assert_eq!(
            errors[0].message(),
            "rule #2: unknown trigger `sometimes`, expected one of `every`, `at`, `watch`, `login`, `manual`"
        );
    }

    #[test]
    fn errors_about_the_name_do_not_repeat_it() {
        let errors = errors(&VALID.replace("\"one\"", "\"rule one\""));
        assert_eq!(
            errors[0].message(),
            "expected a rule name made of letters, digits, `-` and `_`, starting with a letter or digit, found `rule one`"
        );
    }

    #[test]
    fn errors_outside_any_rule_have_no_prefix() {
        let errors = errors(&format!("version = 1\n{VALID}"));
        assert_eq!(
            errors[0].message(),
            "unknown key `version`, expected `rule`"
        );
        assert_eq!(errors[0].location(), Some(Location { line: 1, column: 1 }));
    }

    #[test]
    fn serde_messages_are_reworded() {
        assert_eq!(
            reword("invalid type: integer `6`, expected a duration like `6h`"),
            "expected a duration like `6h`, found integer `6`"
        );
        assert_eq!(
            reword("invalid type: string \"a, expected b\", expected a string"),
            "expected a string, found string \"a, expected b\""
        );
        assert_eq!(
            reword("invalid type: map, expected a string"),
            "expected a string, found a table"
        );
        assert_eq!(
            reword("invalid type: sequence, expected a string"),
            "expected a string, found an array"
        );
        assert_eq!(
            reword("unknown field `when`, expected one of `name`, `trigger`, `action`"),
            "unknown key `when`, expected one of `name`, `trigger`, `action`"
        );
        assert_eq!(reword("missing field `action`"), "missing key `action`");
        assert_eq!(reword("unknown trigger `cron`"), "unknown trigger `cron`");
    }

    #[test]
    fn duplicate_rule_names_are_all_reported() {
        let text = format!("{VALID}{VALID}{}{VALID}", VALID.replace("one", "two"));
        let errors = errors(&text);
        assert_eq!(errors.len(), 2);
        for error in &errors {
            assert_eq!(error.message(), "rule name `one` is used more than once");
        }
        assert_eq!(errors[0].location(), Some(Location { line: 6, column: 8 }));
        assert_eq!(
            errors[1].location(),
            Some(Location {
                line: 14,
                column: 8
            })
        );
    }

    #[test]
    fn error_at_points_at_a_value_and_names_the_rule() {
        let loaded = load_str("nap.toml", VALID).unwrap();
        let cwd = loaded.error_at(
            &KeyPath::rule(0).key("action").key("cwd"),
            "no such directory",
        );
        assert_eq!(cwd.message(), "rule `one`: no such directory");
        assert_eq!(&VALID[cwd.span().unwrap()], "\"~/code\"");
    }

    #[test]
    fn load_file_reports_a_missing_file() {
        let path = Path::new("/nonexistent/nap/nap.toml");
        let error = load_file(path).unwrap_err();
        assert_eq!(
            error.to_string(),
            "cannot read config file `/nonexistent/nap/nap.toml`"
        );
        assert!(matches!(error, LoadError::Read { .. }));
    }
}
