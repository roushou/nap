//! When a rule runs.

use std::fmt;

use schemars::JsonSchema;
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

use super::de::{ExtraKey, keyword, seq};
use super::duration::Interval;
use super::path::ConfigPath;
use super::time_of_day::TimeOfDay;

/// When a rule runs.
///
/// Externally tagged: the variant name is the key. Triggers that carry a
/// value are one-key tables, the others are bare strings.
///
/// ```toml
/// trigger = { every = "6h" }
/// trigger = { at = "03:00" }
/// trigger = { watch = ["~/Downloads"] }
/// trigger = "login"
/// trigger = "manual"
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Trigger {
    /// Run periodically, once per interval: `{ every = "6h" }`.
    Every(Interval),
    /// Run once a day at a local time: `{ at = "03:00" }`.
    At(TimeOfDay),
    /// Run when something changes under any of these paths:
    /// `{ watch = ["~/Downloads"] }`.
    Watch(WatchPaths),
    /// Run when the user logs in: `"login"`.
    Login,
    /// Run only when asked to, with `nap run <rule>`: `"manual"`.
    Manual,
}

#[derive(Clone, Copy)]
enum TriggerKey {
    Every,
    At,
    Watch,
    Login,
    Manual,
}

impl TriggerKey {
    const ALL: &'static [(&'static str, TriggerKey)] = &[
        ("every", TriggerKey::Every),
        ("at", TriggerKey::At),
        ("watch", TriggerKey::Watch),
        ("login", TriggerKey::Login),
        ("manual", TriggerKey::Manual),
    ];
}

impl<'de> Deserialize<'de> for TriggerKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        keyword(deserializer, "trigger", Self::ALL)
    }
}

// Hand-written rather than derived: serde's derive accepts exactly the same
// shapes, but its errors for the common mistakes ("wanted exactly 1 element")
// don't tell the user what to write instead.
impl<'de> Deserialize<'de> for Trigger {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct TriggerVisitor;

        impl<'de> Visitor<'de> for TriggerVisitor {
            type Value = Trigger;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a trigger like `{ every = \"6h\" }` or `\"manual\"`")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Trigger, E> {
                let example = match value {
                    "login" => return Ok(Trigger::Login),
                    "manual" => return Ok(Trigger::Manual),
                    "every" => r#"{ every = "6h" }"#,
                    "at" => r#"{ at = "03:00" }"#,
                    "watch" => r#"{ watch = ["~/Downloads"] }"#,
                    other => {
                        return Err(E::custom(format_args!(
                            "unknown trigger `{other}`, expected one of `every`, `at`, `watch`, `login`, `manual`"
                        )));
                    }
                };
                Err(E::custom(format_args!(
                    "trigger `{value}` needs a value, like `{example}`"
                )))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Trigger, A::Error> {
                let Some(key) = map.next_key::<TriggerKey>()? else {
                    return Err(de::Error::custom(
                        "expected a trigger like `{ every = \"6h\" }` or `\"manual\"`, found an empty table",
                    ));
                };
                let trigger = match key {
                    TriggerKey::Every => Trigger::Every(map.next_value()?),
                    TriggerKey::At => Trigger::At(map.next_value()?),
                    TriggerKey::Watch => Trigger::Watch(map.next_value()?),
                    TriggerKey::Login => {
                        return Err(de::Error::custom(
                            "trigger `login` takes no value, write `trigger = \"login\"`",
                        ));
                    }
                    TriggerKey::Manual => {
                        return Err(de::Error::custom(
                            "trigger `manual` takes no value, write `trigger = \"manual\"`",
                        ));
                    }
                };
                // Keys that are not triggers at all (`kind`, `type`, …) were
                // already rejected by `TriggerKey`; this catches the rest.
                map.next_key_seed(ExtraKey("a trigger is a single key and its value"))?;
                Ok(trigger)
            }
        }

        deserializer.deserialize_any(TriggerVisitor)
    }
}

/// The paths of a `watch` trigger: at least one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(transparent)]
pub struct WatchPaths(#[schemars(length(min = 1))] Vec<ConfigPath>);

/// Why a list of paths is not acceptable for a `watch` trigger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("expected at least one path to watch, found an empty array")]
pub struct WatchPathsError;

impl WatchPaths {
    /// Builds the list, which must not be empty.
    pub fn new(paths: Vec<ConfigPath>) -> Result<Self, WatchPathsError> {
        if paths.is_empty() {
            Err(WatchPathsError)
        } else {
            Ok(Self(paths))
        }
    }

    /// The watched paths, as written in the config.
    pub fn as_slice(&self) -> &[ConfigPath] {
        &self.0
    }
}

impl<'de> Deserialize<'de> for WatchPaths {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let paths = seq(deserializer, "an array of paths like `[\"~/Downloads\"]`")?;
        Self::new(paths).map_err(de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::test_util::{accept, reject, round_trip};

    #[test]
    fn every_variant_loads_and_round_trips() {
        let every: Trigger = accept(r#"{ every = "6h" }"#);
        assert_eq!(every, Trigger::Every("6h".parse().unwrap()));

        let at: Trigger = accept(r#"{ at = "03:00" }"#);
        assert_eq!(at, Trigger::At("03:00".parse().unwrap()));

        let watch: Trigger = accept(r#"{ watch = ["~/Downloads", "/var/log"] }"#);
        let Trigger::Watch(paths) = &watch else {
            panic!("expected watch, got {watch:?}")
        };
        let paths: Vec<&str> = paths.as_slice().iter().map(ConfigPath::as_str).collect();
        assert_eq!(paths, ["~/Downloads", "/var/log"]);

        let login: Trigger = accept(r#""login""#);
        assert_eq!(login, Trigger::Login);

        let manual: Trigger = accept(r#""manual""#);
        assert_eq!(manual, Trigger::Manual);

        for trigger in [every, at, watch, login, manual] {
            round_trip(&trigger);
        }
    }

    #[test]
    fn rejects_unknown_triggers() {
        assert_eq!(
            reject::<Trigger>(r#""hourly""#),
            "unknown trigger `hourly`, expected one of `every`, `at`, `watch`, `login`, `manual`"
        );
        assert_eq!(
            reject::<Trigger>(r#"{ cron = "0 * * * *" }"#),
            "unknown trigger `cron`, expected one of `every`, `at`, `watch`, `login`, `manual`"
        );
    }

    #[test]
    fn rejects_internal_tagging() {
        // Which of the two messages appears depends on which key sorts first.
        assert_eq!(
            reject::<Trigger>(r#"{ kind = "interval", every = "6h" }"#),
            "a trigger is a single key and its value, found extra key `kind`"
        );
        assert_eq!(
            reject::<Trigger>(r#"{ kind = "watch", watch = ["~/Downloads"] }"#),
            "unknown trigger `kind`, expected one of `every`, `at`, `watch`, `login`, `manual`"
        );
    }

    #[test]
    fn rejects_more_than_one_trigger() {
        assert_eq!(
            reject::<Trigger>(r#"{ every = "6h", at = "03:00" }"#),
            "a trigger is a single key and its value, found extra key `every`"
        );
        assert_eq!(
            reject::<Trigger>("{}"),
            "expected a trigger like `{ every = \"6h\" }` or `\"manual\"`, found an empty table"
        );
    }

    #[test]
    fn explains_which_triggers_take_a_value() {
        assert_eq!(
            reject::<Trigger>(r#""every""#),
            "trigger `every` needs a value, like `{ every = \"6h\" }`"
        );
        assert_eq!(
            reject::<Trigger>(r#"{ login = true }"#),
            "trigger `login` takes no value, write `trigger = \"login\"`"
        );
        assert_eq!(
            reject::<Trigger>(r#"{ manual = {} }"#),
            "trigger `manual` takes no value, write `trigger = \"manual\"`"
        );
    }

    #[test]
    fn rejects_bad_values_inside_a_trigger() {
        assert_eq!(
            reject::<Trigger>(r#"{ every = "6 fortnights" }"#),
            "expected a duration like `6h` or `1h 30m`, found `6 fortnights`"
        );
        assert_eq!(
            reject::<Trigger>(r#"{ at = "3am" }"#),
            "expected a 24-hour time of day like `03:00` or `18:30`, found `3am`"
        );
        assert_eq!(
            reject::<Trigger>(r#"{ watch = [] }"#),
            "expected at least one path to watch, found an empty array"
        );
        assert_eq!(
            reject::<Trigger>(r#"{ watch = "~/Downloads" }"#),
            "invalid type: string \"~/Downloads\", expected an array of paths like `[\"~/Downloads\"]`"
        );
        assert_eq!(
            reject::<Trigger>(r#"{ watch = ["Downloads"] }"#),
            "expected an absolute path or one starting with `~/`, found `Downloads`"
        );
        assert_eq!(
            reject::<Trigger>("5"),
            "invalid type: integer `5`, expected a trigger like `{ every = \"6h\" }` or `\"manual\"`"
        );
    }
}
