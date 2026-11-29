//! The top of the config: the file and its rules.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::action::Action;
use super::condition::When;
use super::for_each::ForEach;
use super::name::RuleName;
use super::trigger::Trigger;

/// A whole Nap config file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(title = "Nap config")]
pub struct Config {
    /// The rules, one per `[[rule]]` block.
    #[serde(default, rename = "rule", skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<Rule>,
}

/// One rule: when something should happen, and what to do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    /// Unique name of the rule, used by `nap run <rule>` and in the history.
    pub name: RuleName,
    /// When the rule runs.
    pub trigger: Trigger,
    /// What must also be true of the machine for the rule to run when its
    /// trigger fires. If left out, the rule runs every time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "When")]
    pub when: Option<When>,
    /// Run the action once in each of several directories, instead of
    /// once. The action then runs with each item as its working directory.
    #[serde(default, rename = "for-each", skip_serializing_if = "Option::is_none")]
    #[schemars(with = "ForEach")]
    pub for_each: Option<ForEach>,
    /// What the rule does.
    pub action: Action,
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = r#"
[[rule]]
name = "reclaim-rust-targets"
trigger = { every = "6h" }
action = {
  exec = ["cargo", "sweep", "--time", "14", "-r", "~/code"],
  timeout = "30m",
}

[[rule]]
name = "reclaim-when-low"
trigger = { every = "6h" }
when = { disk-free = { below = "30GiB" }, power = "ac" }
action = { exec = ["true"] }

[[rule]]
name = "morning-reminder"
trigger = { at = "09:00" }
action = { notify = "Stand up and stretch", title = "Nap" }

[[rule]]
name = "tidy-downloads"
trigger = "manual"
action = { exec = ["true"], cwd = "~/Downloads", env = { LC_ALL = "C" } }
"#;

    #[test]
    fn config_round_trips() {
        let config: Config = toml::from_str(EXAMPLE).unwrap();
        assert_eq!(config.rules.len(), 4);
        assert!(config.rules[0].when.is_none() && config.rules[1].when.is_some());
        let text = toml::to_string(&config).unwrap();
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(back, config, "round trip through:\n{text}");
    }

    #[test]
    fn an_empty_file_is_a_config_with_no_rules() {
        let config: Config = toml::from_str("").unwrap();
        assert_eq!(config, Config::default());
        assert_eq!(toml::to_string(&config).unwrap(), "");
    }

    #[test]
    fn rejects_unknown_keys() {
        let error = toml::from_str::<Config>("rules = []").unwrap_err();
        assert_eq!(error.message(), "unknown field `rules`, expected `rule`");

        let error = toml::from_str::<Config>(
            "[[rule]]\nname = \"a\"\ntrigger = \"manual\"\naction = { exec = [\"true\"] }\nschedule = \"daily\"\n",
        )
        .unwrap_err();
        assert_eq!(
            error.message(),
            "unknown field `schedule`, expected one of `name`, `trigger`, `when`, `for-each`, `action`"
        );
    }
}
