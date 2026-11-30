//! Facts about the machine, and deciding whether a `when` condition holds.

use std::path::{Path, PathBuf};

use crate::manifest::{Bytes, Comparison, PowerSource, When};

/// Reads facts about the machine. Implemented per platform.
///
/// Reading a fact changes nothing, so this is not part of [`Effects`]: a
/// dry run reads real facts. It is a trait so that tests can supply them.
///
/// [`Effects`]: super::effects::Effects
pub trait Facts {
    /// Free space on the volume that holds `path`.
    fn disk_free(&mut self, path: &Path) -> Result<Bytes, FactError>;

    /// What the machine is running on.
    fn power(&mut self) -> Result<PowerSource, FactError>;
}

/// A fact could not be read. That is different from the fact being false:
/// the condition has no answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("cannot read {fact}: {detail}")]
pub struct FactError {
    /// Which fact, as it should appear in a message: "`power`", or
    /// "`disk-free` of `/Volumes/Data`".
    pub fact: String,
    /// What went wrong.
    pub detail: String,
}

/// Whether a `when` condition holds, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evaluation {
    /// Whether the whole condition holds.
    pub holds: bool,
    /// One entry per key of the `when` table; all must hold.
    pub checks: Vec<Check>,
}

/// One part of a condition, with what was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    /// What was tested and what it turned out to be, or the name of a group.
    pub text: String,
    /// Whether this part holds.
    pub holds: bool,
    /// What was tested and found, for programs; `text` says it for people.
    pub kind: CheckKind,
    /// The parts of a group (`any of`, `all of`, `not`); empty for a fact.
    pub parts: Vec<Check>,
}

/// What a [`Check`] tested: a fact, with what was read and what was wanted,
/// or a group of checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckKind {
    /// Free space on the volume that holds `path`.
    DiskFree {
        /// Where it was measured, with `~` expanded.
        path: PathBuf,
        /// The free space found.
        free: Bytes,
        /// What it had to be.
        wanted: Comparison<Bytes>,
    },
    /// What the machine runs on.
    Power {
        /// The power source found.
        power: PowerSource,
        /// The one it had to be.
        wanted: PowerSource,
    },
    /// `any`: at least one part must hold.
    Any,
    /// `all`, or a table of several facts inside `any` or `all`: every part
    /// must hold.
    All,
    /// `not`: its one part must not hold.
    Not,
}

impl Evaluation {
    /// The parts that keep the condition from holding, on one line.
    pub fn failing(&self) -> String {
        let failing: Vec<String> = self
            .checks
            .iter()
            .filter(|check| !check.holds)
            .map(Check::on_one_line)
            .collect();
        failing.join("; ")
    }
}

impl Check {
    fn fact(text: String, holds: bool, kind: CheckKind) -> Self {
        Self {
            text,
            holds,
            kind,
            parts: Vec::new(),
        }
    }

    /// The check and everything under it, on one line.
    pub fn on_one_line(&self) -> String {
        if self.parts.is_empty() {
            return self.text.clone();
        }
        let parts: Vec<String> = self.parts.iter().map(Self::on_one_line).collect();
        format!("{} ({})", self.text, parts.join("; "))
    }
}

/// Decides whether `when` holds right now, reading each fact it names.
/// `home` is where `~` in a path leads, and the default place to measure
/// free space.
pub fn evaluate(
    when: &When,
    home: Option<&Path>,
    facts: &mut dyn Facts,
) -> Result<Evaluation, FactError> {
    let checks = table(when, home, facts)?;
    Ok(Evaluation {
        holds: checks.iter().all(|check| check.holds),
        checks,
    })
}

/// The checks of one table. A table holds when all of them do.
fn table(when: &When, home: Option<&Path>, facts: &mut dyn Facts) -> Result<Vec<Check>, FactError> {
    let mut checks = Vec::new();

    if let Some(disk_free) = &when.disk_free {
        let no_home = |detail: &str| FactError {
            fact: "`disk-free`".to_owned(),
            detail: detail.to_owned(),
        };
        let path = match &disk_free.path {
            Some(path) => path
                .expand(home)
                .map_err(|error| no_home(&error.to_string()))?,
            None => home
                .ok_or_else(|| no_home("the home directory is unknown; give a `path`"))?
                .to_owned(),
        };
        let free = facts.disk_free(&path)?;
        let text = format!(
            "disk-free of `{}` is {}, wanted {}",
            path.display(),
            free.approximately(),
            disk_free.range
        );
        checks.push(Check::fact(
            text,
            disk_free.range.holds(&free),
            CheckKind::DiskFree {
                path,
                free,
                wanted: disk_free.range,
            },
        ));
    }

    if let Some(wanted) = when.power {
        let power = facts.power()?;
        checks.push(Check::fact(
            format!("power is {power}, wanted {wanted}"),
            power == wanted,
            CheckKind::Power { power, wanted },
        ));
    }

    if let Some(alternatives) = &when.any {
        let parts = group(alternatives, home, facts)?;
        let holds = parts.iter().any(|part| part.holds);
        checks.push(Check {
            text: "any of".to_owned(),
            holds,
            kind: CheckKind::Any,
            parts,
        });
    }

    if let Some(conditions) = &when.all {
        let parts = group(conditions, home, facts)?;
        let holds = parts.iter().all(|part| part.holds);
        checks.push(Check {
            text: "all of".to_owned(),
            holds,
            kind: CheckKind::All,
            parts,
        });
    }

    if let Some(negated) = &when.not {
        let inner = as_one(table(negated, home, facts)?);
        checks.push(Check {
            text: "not".to_owned(),
            holds: !inner.holds,
            kind: CheckKind::Not,
            parts: vec![inner],
        });
    }

    Ok(checks)
}

/// One check per table in an `any` or `all` array.
fn group(
    tables: &[When],
    home: Option<&Path>,
    facts: &mut dyn Facts,
) -> Result<Vec<Check>, FactError> {
    tables
        .iter()
        .map(|when| table(when, home, facts).map(as_one))
        .collect()
}

/// A table's checks as a single check: itself if there is only one,
/// otherwise a group that holds when all of them do.
fn as_one(mut checks: Vec<Check>) -> Check {
    if checks.len() == 1
        && let Some(only) = checks.pop()
    {
        return only;
    }
    let holds = checks.iter().all(|check| check.holds);
    Check {
        text: "all of".to_owned(),
        holds,
        kind: CheckKind::All,
        parts: checks,
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use super::*;

    /// Facts with fixed answers.
    #[derive(Default)]
    pub(crate) struct FixedFacts {
        pub(crate) disk_free: BTreeMap<PathBuf, u64>,
        pub(crate) power: Option<PowerSource>,
        pub(crate) asked: Vec<String>,
    }

    impl FixedFacts {
        pub(crate) fn new(free_at_home_gib: u64, power: PowerSource) -> Self {
            let disk_free = BTreeMap::from([(PathBuf::from("/home/nap"), free_at_home_gib << 30)]);
            Self {
                disk_free,
                power: Some(power),
                asked: Vec::new(),
            }
        }
    }

    impl Facts for FixedFacts {
        fn disk_free(&mut self, path: &Path) -> Result<Bytes, FactError> {
            self.asked.push(format!("disk-free {}", path.display()));
            self.disk_free
                .get(path)
                .copied()
                .map(Bytes::new)
                .ok_or_else(|| FactError {
                    fact: format!("`disk-free` of `{}`", path.display()),
                    detail: "No such file or directory".to_owned(),
                })
        }

        fn power(&mut self) -> Result<PowerSource, FactError> {
            self.asked.push("power".to_owned());
            self.power.ok_or_else(|| FactError {
                fact: "`power`".to_owned(),
                detail: "no answer".to_owned(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::testing::FixedFacts;
    use super::*;

    fn when(text: &str) -> When {
        let config = format!(
            "[[rule]]\nname = \"r\"\ntrigger = \"manual\"\nwhen = {text}\naction = {{ exec = [\"true\"] }}\n"
        );
        let mut rules = crate::manifest::load_str("nap.toml", config)
            .unwrap()
            .into_config()
            .rules;
        rules.remove(0).when.unwrap()
    }

    fn eval(text: &str, facts: &mut FixedFacts) -> Evaluation {
        evaluate(&when(text), Some(Path::new("/home/nap")), facts).unwrap()
    }

    /// The evaluation as indented lines, each marked with whether it holds.
    fn lines(evaluation: &Evaluation) -> Vec<String> {
        fn walk(check: &Check, depth: usize, out: &mut Vec<String>) {
            let mark = if check.holds { "+" } else { "-" };
            out.push(format!("{}{mark} {}", "  ".repeat(depth), check.text));
            for part in &check.parts {
                walk(part, depth + 1, out);
            }
        }
        let mut out = Vec::new();
        for check in &evaluation.checks {
            walk(check, 0, &mut out);
        }
        out
    }

    #[test]
    fn free_space_is_measured_at_home_by_default_and_compared() {
        let mut facts = FixedFacts::new(29, PowerSource::Ac);
        let low = eval(r#"{ disk-free = { below = "30GiB" } }"#, &mut facts);
        assert!(low.holds);
        assert_eq!(
            lines(&low),
            ["+ disk-free of `/home/nap` is 29.0GiB, wanted below 30GiB"]
        );
        assert_eq!(facts.asked, ["disk-free /home/nap"]);

        let roomy = eval(
            r#"{ disk-free = { above = "5GiB", below = "20GiB" } }"#,
            &mut facts,
        );
        assert!(!roomy.holds);
        assert_eq!(
            lines(&roomy),
            ["- disk-free of `/home/nap` is 29.0GiB, wanted above 5GiB and below 20GiB"]
        );
    }

    #[test]
    fn free_space_can_be_measured_elsewhere_with_tilde_expanded() {
        let mut facts = FixedFacts::new(29, PowerSource::Ac);
        facts
            .disk_free
            .insert(PathBuf::from("/Volumes/Data"), 3 << 30);
        facts
            .disk_free
            .insert(PathBuf::from("/home/nap/code"), 500 << 30);

        let data = eval(
            r#"{ disk-free = { path = "/Volumes/Data", below = "5GiB" } }"#,
            &mut facts,
        );
        assert_eq!(
            lines(&data),
            ["+ disk-free of `/Volumes/Data` is 3.0GiB, wanted below 5GiB"]
        );
        let code = eval(
            r#"{ disk-free = { path = "~/code", below = "5GiB" } }"#,
            &mut facts,
        );
        assert_eq!(
            lines(&code),
            ["- disk-free of `/home/nap/code` is 500.0GiB, wanted below 5GiB"]
        );
    }

    #[test]
    fn every_fact_in_a_table_must_hold() {
        let text = r#"{ disk-free = { below = "30GiB" }, power = "ac" }"#;
        let plugged_in = eval(text, &mut FixedFacts::new(29, PowerSource::Ac));
        assert!(plugged_in.holds);
        assert_eq!(plugged_in.failing(), "");

        let on_battery = eval(text, &mut FixedFacts::new(29, PowerSource::Battery));
        assert!(!on_battery.holds);
        assert_eq!(
            lines(&on_battery),
            [
                "+ disk-free of `/home/nap` is 29.0GiB, wanted below 30GiB",
                "- power is battery, wanted ac"
            ]
        );
        assert_eq!(on_battery.failing(), "power is battery, wanted ac");
    }

    #[test]
    fn any_holds_when_one_alternative_does() {
        let text = r#"{ any = [{ power = "ac" }, { disk-free = { below = "5GiB" } }] }"#;
        let neither = eval(text, &mut FixedFacts::new(29, PowerSource::Battery));
        assert!(!neither.holds);
        assert_eq!(
            lines(&neither),
            [
                "- any of",
                "  - power is battery, wanted ac",
                "  - disk-free of `/home/nap` is 29.0GiB, wanted below 5GiB"
            ]
        );
        assert_eq!(
            neither.failing(),
            "any of (power is battery, wanted ac; disk-free of `/home/nap` is 29.0GiB, wanted below 5GiB)"
        );

        assert!(eval(text, &mut FixedFacts::new(29, PowerSource::Ac)).holds);
        assert!(eval(text, &mut FixedFacts::new(2, PowerSource::Battery)).holds);
    }

    #[test]
    fn all_lets_one_fact_be_tested_twice() {
        let text = r#"{ all = [
            { disk-free = { below = "30GiB" } },
            { disk-free = { path = "/Volumes/Data", below = "100GiB" } },
        ] }"#;
        let mut facts = FixedFacts::new(29, PowerSource::Ac);
        facts
            .disk_free
            .insert(PathBuf::from("/Volumes/Data"), 200 << 30);
        let evaluation = eval(text, &mut facts);
        assert!(!evaluation.holds);
        assert_eq!(
            lines(&evaluation),
            [
                "- all of",
                "  + disk-free of `/home/nap` is 29.0GiB, wanted below 30GiB",
                "  - disk-free of `/Volumes/Data` is 200.0GiB, wanted below 100GiB"
            ]
        );
    }

    #[test]
    fn not_inverts_and_a_table_inside_a_group_is_one_part() {
        let text = r#"{ not = { power = "battery" }, any = [{ power = "battery", disk-free = { below = "30GiB" } }] }"#;
        let evaluation = eval(text, &mut FixedFacts::new(29, PowerSource::Ac));
        assert!(!evaluation.holds);
        assert_eq!(
            lines(&evaluation),
            [
                "- any of",
                "  - all of",
                "    + disk-free of `/home/nap` is 29.0GiB, wanted below 30GiB",
                "    - power is ac, wanted battery",
                "+ not",
                "  - power is ac, wanted battery",
            ]
        );
    }

    #[test]
    fn a_fact_that_cannot_be_read_is_an_error_not_false() {
        let mut facts = FixedFacts {
            power: None,
            ..FixedFacts::new(29, PowerSource::Ac)
        };
        let error = evaluate(&when(r#"{ power = "ac" }"#), None, &mut facts).unwrap_err();
        assert_eq!(error.to_string(), "cannot read `power`: no answer");

        let unmounted = when(r#"{ disk-free = { path = "/Volumes/Gone", below = "5GiB" } }"#);
        let error = evaluate(&unmounted, None, &mut facts).unwrap_err();
        assert_eq!(
            error.to_string(),
            "cannot read `disk-free` of `/Volumes/Gone`: No such file or directory"
        );

        // Even inside `not`, where "false" would have turned into "true".
        let negated =
            when(r#"{ not = { disk-free = { path = "/Volumes/Gone", below = "5GiB" } } }"#);
        assert!(evaluate(&negated, None, &mut facts).is_err());
    }

    #[test]
    fn the_default_volume_needs_a_home_directory() {
        let mut facts = FixedFacts::new(29, PowerSource::Ac);
        let error = evaluate(
            &when(r#"{ disk-free = { below = "30GiB" } }"#),
            None,
            &mut facts,
        )
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "cannot read `disk-free`: the home directory is unknown; give a `path`"
        );
        let error = evaluate(
            &when(r#"{ disk-free = { path = "~", below = "30GiB" } }"#),
            None,
            &mut facts,
        )
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "cannot read `disk-free`: cannot expand `~`: the home directory is unknown"
        );
        assert!(facts.asked.is_empty());
    }
}
