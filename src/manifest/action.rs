//! What a rule does.

use std::collections::BTreeMap;
use std::fmt;

use schemars::JsonSchema;
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

use super::argv::Argv;
use super::de::keyword;
use super::duration::{Timeout, Within};
use super::name::EnvName;
use super::path::ConfigPath;

/// What a rule does when it runs.
///
/// The key that names the action (`exec` or `notify`) holds its main value,
/// and that action's options sit next to it in the same table:
///
/// ```toml
/// action = { exec = ["cargo", "sweep", "-r", "~/code"], timeout = "30m" }
/// action = { notify = "Disk is almost full", title = "Nap" }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum Action {
    /// Run a command.
    Exec(ExecAction),
    /// Show a desktop notification.
    Notify(NotifyAction),
}

/// Run a command.
// Not `Deserialize`: actions are only ever loaded through `Action`, which
// rejects unknown and misplaced keys with errors that name the right action.
// The `schemars(with)` on optional keys keeps `null` out of the schema, since
// TOML has no null: a key is either present or absent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExecAction {
    /// The command to run, as an array: the program, then its arguments.
    pub exec: Argv,
    /// Directory to run the command in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "ConfigPath")]
    pub cwd: Option<ConfigPath>,
    /// Stop the command if it runs longer than this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Timeout")]
    pub timeout: Option<Timeout>,
    /// Environment variables to set for the command, on top of Nap's own
    /// environment.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<EnvName, String>,
    /// Ask a person before running, each time the scheduler starts the rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Confirm")]
    pub confirm: Option<Confirm>,
}

/// Ask before running: the scheduler posts a request, answered with
/// `nap confirm <rule>` or `nap skip <rule>`. Nothing runs without a yes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, expecting = "a table like `{ within = \"2h\" }`")]
pub struct Confirm {
    /// How long to wait for an answer. With none by then, the firing is
    /// skipped.
    pub within: Within,
}

/// Show a desktop notification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NotifyAction {
    /// The text of the notification.
    pub notify: String,
    /// The notification's title. Defaults to the rule's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String")]
    pub title: Option<String>,
}

#[derive(Clone, Copy)]
enum ActionKey {
    Exec,
    Notify,
    Cwd,
    Timeout,
    Env,
    Confirm,
    Title,
}

impl ActionKey {
    const ALL: &'static [(&'static str, ActionKey)] = &[
        ("exec", ActionKey::Exec),
        ("notify", ActionKey::Notify),
        ("cwd", ActionKey::Cwd),
        ("timeout", ActionKey::Timeout),
        ("env", ActionKey::Env),
        ("confirm", ActionKey::Confirm),
        ("title", ActionKey::Title),
    ];
}

impl<'de> Deserialize<'de> for ActionKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        keyword(deserializer, "action key", Self::ALL)
    }
}

impl<'de> Deserialize<'de> for Action {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ActionVisitor;

        impl<'de> Visitor<'de> for ActionVisitor {
            type Value = Action;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an action table like `{ exec = [\"cargo\", \"clean\"] }`")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Action, A::Error> {
                let mut exec: Option<Argv> = None;
                let mut notify: Option<String> = None;
                let mut cwd: Option<ConfigPath> = None;
                let mut timeout: Option<Timeout> = None;
                let mut env: Option<BTreeMap<EnvName, String>> = None;
                let mut confirm: Option<Confirm> = None;
                let mut title: Option<String> = None;

                // TOML rejects duplicate keys, so each arm runs at most once.
                while let Some(key) = map.next_key::<ActionKey>()? {
                    match key {
                        ActionKey::Exec => exec = Some(map.next_value()?),
                        ActionKey::Notify => notify = Some(map.next_value()?),
                        ActionKey::Cwd => cwd = Some(map.next_value()?),
                        ActionKey::Timeout => timeout = Some(map.next_value()?),
                        ActionKey::Env => env = Some(map.next_value()?),
                        ActionKey::Confirm => confirm = Some(map.next_value()?),
                        ActionKey::Title => title = Some(map.next_value()?),
                    }
                }

                let misplaced = |key: &str, belongs_to: &str, found: &str| {
                    de::Error::custom(format_args!(
                        "`{key}` only applies to `{belongs_to}` actions, but this action is `{found}`"
                    ))
                };

                match (exec, notify) {
                    (Some(_), Some(_)) => Err(de::Error::custom(
                        "expected an action with either `exec` or `notify`, found both",
                    )),
                    (None, None) => Err(de::Error::custom(
                        "expected an action with either `exec` or `notify`, found neither",
                    )),
                    (Some(exec), None) => {
                        if title.is_some() {
                            return Err(misplaced("title", "notify", "exec"));
                        }
                        Ok(Action::Exec(ExecAction {
                            exec,
                            cwd,
                            timeout,
                            env: env.unwrap_or_default(),
                            confirm,
                        }))
                    }
                    (None, Some(notify)) => {
                        if cwd.is_some() {
                            return Err(misplaced("cwd", "exec", "notify"));
                        }
                        if timeout.is_some() {
                            return Err(misplaced("timeout", "exec", "notify"));
                        }
                        if env.is_some() {
                            return Err(misplaced("env", "exec", "notify"));
                        }
                        if confirm.is_some() {
                            return Err(misplaced("confirm", "exec", "notify"));
                        }
                        Ok(Action::Notify(NotifyAction { notify, title }))
                    }
                }
            }
        }

        deserializer.deserialize_map(ActionVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::test_util::{accept, reject, round_trip};

    #[test]
    fn exec_loads_with_and_without_options() {
        let bare: Action = accept(r#"{ exec = ["cargo", "clean"] }"#);
        let Action::Exec(exec) = &bare else {
            panic!("expected exec, got {bare:?}")
        };
        assert_eq!(exec.exec.program(), "cargo");
        assert_eq!(
            (&exec.cwd, &exec.timeout, exec.env.len(), exec.confirm),
            (&None, &None, 0, None)
        );
        round_trip(&bare);

        let full: Action = accept(
            r#"{
                exec = ["cargo", "sweep", "--time", "14"],
                cwd = "~/code",
                timeout = "30m",
                env = { CARGO_TERM_COLOR = "never", RUST_LOG = "" },
                confirm = { within = "2h" },
            }"#,
        );
        let Action::Exec(exec) = &full else {
            panic!("expected exec, got {full:?}")
        };
        assert_eq!(exec.cwd.as_ref().map(ConfigPath::as_str), Some("~/code"));
        assert_eq!(exec.timeout.map(|t| t.get().as_secs()), Some(1800));
        let env: Vec<(&str, &str)> = exec
            .env
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        assert_eq!(env, [("CARGO_TERM_COLOR", "never"), ("RUST_LOG", "")]);
        assert_eq!(
            exec.confirm.map(|confirm| confirm.within.get().as_secs()),
            Some(7200)
        );
        round_trip(&full);
    }

    #[test]
    fn notify_loads_with_and_without_title() {
        let bare: Action = accept(r#"{ notify = "Disk is almost full" }"#);
        assert_eq!(
            bare,
            Action::Notify(NotifyAction {
                notify: "Disk is almost full".into(),
                title: None
            })
        );
        round_trip(&bare);

        let titled: Action = accept(r#"{ notify = "Disk is almost full", title = "Nap" }"#);
        assert_eq!(
            titled,
            Action::Notify(NotifyAction {
                notify: "Disk is almost full".into(),
                title: Some("Nap".into()),
            })
        );
        round_trip(&titled);
    }

    #[test]
    fn rejects_unknown_keys() {
        assert_eq!(
            reject::<Action>(r#"{ exec = ["true"], timeot = "5m" }"#),
            "unknown action key `timeot`, expected one of `exec`, `notify`, `cwd`, `timeout`, `env`, `confirm`, `title`"
        );
        assert_eq!(
            reject::<Action>(r#"{ shell = "cargo clean" }"#),
            "unknown action key `shell`, expected one of `exec`, `notify`, `cwd`, `timeout`, `env`, `confirm`, `title`"
        );
    }

    #[test]
    fn rejects_zero_or_two_actions() {
        assert_eq!(
            reject::<Action>(r#"{ exec = ["true"], notify = "done" }"#),
            "expected an action with either `exec` or `notify`, found both"
        );
        assert_eq!(
            reject::<Action>(r#"{ timeout = "5m" }"#),
            "expected an action with either `exec` or `notify`, found neither"
        );
        assert_eq!(
            reject::<Action>("{}"),
            "expected an action with either `exec` or `notify`, found neither"
        );
    }

    #[test]
    fn rejects_options_of_the_other_action() {
        assert_eq!(
            reject::<Action>(r#"{ exec = ["true"], title = "Nap" }"#),
            "`title` only applies to `notify` actions, but this action is `exec`"
        );
        assert_eq!(
            reject::<Action>(r#"{ notify = "hi", timeout = "5m" }"#),
            "`timeout` only applies to `exec` actions, but this action is `notify`"
        );
        assert_eq!(
            reject::<Action>(r#"{ notify = "hi", cwd = "~" }"#),
            "`cwd` only applies to `exec` actions, but this action is `notify`"
        );
        assert_eq!(
            reject::<Action>(r#"{ notify = "hi", env = {} }"#),
            "`env` only applies to `exec` actions, but this action is `notify`"
        );
        assert_eq!(
            reject::<Action>(r#"{ notify = "hi", confirm = { within = "1h" } }"#),
            "`confirm` only applies to `exec` actions, but this action is `notify`"
        );
    }

    #[test]
    fn rejects_bad_option_values() {
        assert_eq!(
            reject::<Action>(r#"{ exec = "cargo clean" }"#),
            "expected a command as an array of strings like `[\"cargo\", \"clean\"]`, found the string `cargo clean` (Nap does not run commands through a shell)"
        );
        assert_eq!(
            reject::<Action>(r#"{ exec = ["true"], timeout = "5 minutes-ish" }"#),
            "expected a duration like `6h` or `1h 30m`, found `5 minutes-ish`"
        );
        assert_eq!(
            reject::<Action>(r#"{ exec = ["true"], cwd = "code" }"#),
            "expected an absolute path or one starting with `~/`, found `code`"
        );
        assert_eq!(
            reject::<Action>(r#"{ exec = ["true"], env = { "MY-VAR" = "1" } }"#),
            "expected an environment variable name made of letters, digits and `_`, not starting with a digit, found `MY-VAR`"
        );
        assert_eq!(
            reject::<Action>(r#"{ exec = ["true"], confirm = {} }"#),
            "missing field `within`"
        );
        assert_eq!(
            reject::<Action>(r#"{ exec = ["true"], confirm = { within = "1h", after = "5m" } }"#),
            "unknown field `after`, expected `within`"
        );
        assert_eq!(
            reject::<Action>(r#"{ exec = ["true"], confirm = "2h" }"#),
            "invalid type: string \"2h\", expected a table like `{ within = \"2h\" }`"
        );
        assert_eq!(
            reject::<Action>(r#"{ exec = ["true"], env = { DEBUG = 1 } }"#),
            "invalid type: integer `1`, expected a string"
        );
        assert_eq!(
            reject::<Action>(r#""cargo clean""#),
            "invalid type: string \"cargo clean\", expected an action table like `{ exec = [\"cargo\", \"clean\"] }`"
        );
    }
}
