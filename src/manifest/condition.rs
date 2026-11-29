//! Conditions: what must be true of the machine for a rule to run.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};

use super::de::keyword;
use super::path::ConfigPath;
use super::size::Bytes;

/// What must hold for a rule to run when its trigger fires.
///
/// A table of facts about the machine. Every fact named must hold. `any`,
/// `all` and `not` combine further tables of the same shape.
///
/// ```toml
/// when = { disk-free = { below = "30GiB" }, power = "ac" }
/// when = { any = [{ power = "ac" }, { disk-free = { below = "5GiB" } }] }
/// when = { not = { power = "battery" } }
/// ```
// These are facts about the machine only. Facts about one item (a path's
// age, a directory's size) belong to a separate type, so that using one
// here is an unknown key rather than a condition that cannot be evaluated.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawWhen", into = "RawWhen")]
pub struct When {
    /// Free space on a volume.
    pub disk_free: Option<DiskFree>,
    /// What the machine is running on.
    pub power: Option<PowerSource>,
    /// At least one of these must hold.
    pub any: Option<Vec<When>>,
    /// Every one of these must hold. Only needed to test one fact twice.
    pub all: Option<Vec<When>>,
    /// This must not hold.
    pub not: Option<Box<When>>,
}

/// Why a table is not an acceptable condition.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WhenError {
    /// The table names no fact and combines nothing.
    #[error(
        "expected a condition such as `{{ disk-free = {{ below = \"30GiB\" }} }}`, found an empty table"
    )]
    Empty,
    /// `any` or `all` holds no conditions.
    #[error("expected at least one condition in `{0}`, found an empty array")]
    EmptyGroup(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
#[serde(expecting = "a condition table like `{ disk-free = { below = \"30GiB\" } }`")]
#[schemars(rename = "When", extend("minProperties" = 1))]
/// What must hold for a rule to run when its trigger fires. Every fact
/// named in the table must hold; `any`, `all` and `not` combine tables.
struct RawWhen {
    /// Free space on a volume.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "DiskFree")]
    disk_free: Option<DiskFree>,
    /// What the machine is running on: `"ac"` or `"battery"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "PowerSource")]
    power: Option<PowerSource>,
    /// At least one of these conditions must hold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<When>", length(min = 1))]
    any: Option<Vec<When>>,
    /// Every one of these conditions must hold. Only needed to test the
    /// same fact twice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<When>", length(min = 1))]
    all: Option<Vec<When>>,
    /// This condition must not hold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "When")]
    not: Option<Box<When>>,
}

impl TryFrom<RawWhen> for When {
    type Error = WhenError;

    fn try_from(raw: RawWhen) -> Result<Self, Self::Error> {
        let RawWhen {
            disk_free,
            power,
            any,
            all,
            not,
        } = raw;
        if disk_free.is_none() && power.is_none() && any.is_none() && all.is_none() && not.is_none()
        {
            return Err(WhenError::Empty);
        }
        for (name, group) in [("any", &any), ("all", &all)] {
            if group.as_ref().is_some_and(Vec::is_empty) {
                return Err(WhenError::EmptyGroup(name));
            }
        }
        Ok(Self {
            disk_free,
            power,
            any,
            all,
            not,
        })
    }
}

impl From<When> for RawWhen {
    fn from(when: When) -> Self {
        let When {
            disk_free,
            power,
            any,
            all,
            not,
        } = when;
        Self {
            disk_free,
            power,
            any,
            all,
            not,
        }
    }
}

impl JsonSchema for When {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        RawWhen::schema_name()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        RawWhen::json_schema(generator)
    }
}

/// A test on the free space of a volume: `{ below = "30GiB" }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawDiskFree", into = "RawDiskFree")]
pub struct DiskFree {
    /// Any path on the volume to measure. The home directory's volume if
    /// not given.
    pub path: Option<ConfigPath>,
    /// What the free space must be.
    pub range: Comparison<Bytes>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(expecting = "a test on free space like `{ below = \"30GiB\" }`")]
#[schemars(rename = "DiskFree", extend("anyOf" = [{ "required": ["below"] }, { "required": ["above"] }]))]
/// A test on the free space of a volume. Give `below`, `above`, or both.
struct RawDiskFree {
    /// Any path on the volume to measure. Defaults to the home directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "ConfigPath")]
    path: Option<ConfigPath>,
    /// Holds when less than this is free.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Bytes")]
    below: Option<Bytes>,
    /// Holds when more than this is free.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Bytes")]
    above: Option<Bytes>,
}

impl TryFrom<RawDiskFree> for DiskFree {
    type Error = ComparisonError;

    fn try_from(raw: RawDiskFree) -> Result<Self, Self::Error> {
        Ok(Self {
            path: raw.path,
            range: Comparison::new(raw.below, raw.above)?,
        })
    }
}

impl From<DiskFree> for RawDiskFree {
    fn from(disk_free: DiskFree) -> Self {
        Self {
            path: disk_free.path,
            below: disk_free.range.below,
            above: disk_free.range.above,
        }
    }
}

impl JsonSchema for DiskFree {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        RawDiskFree::schema_name()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        RawDiskFree::json_schema(generator)
    }
}

/// What a fact with an order (a size, a duration) must be: below a value,
/// above a value, or between two.
///
/// One type for every such fact, so a new fact does not multiply the ways
/// to compare and a new comparison applies to every fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawComparison<T>", into = "RawComparison<T>")]
#[serde(bound(
    deserialize = "T: Deserialize<'de> + PartialOrd + fmt::Display",
    serialize = "T: Serialize + Clone"
))]
pub struct Comparison<T> {
    below: Option<T>,
    above: Option<T>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[serde(expecting = "a comparison like `{ above = \"...\" }` or `{ below = \"...\" }`")]
struct RawComparison<T> {
    #[serde(default = "Option::default", skip_serializing_if = "Option::is_none")]
    below: Option<T>,
    #[serde(default = "Option::default", skip_serializing_if = "Option::is_none")]
    above: Option<T>,
}

impl<T: PartialOrd + fmt::Display> TryFrom<RawComparison<T>> for Comparison<T> {
    type Error = ComparisonError;

    fn try_from(raw: RawComparison<T>) -> Result<Self, Self::Error> {
        Self::new(raw.below, raw.above)
    }
}

impl<T> From<Comparison<T>> for RawComparison<T> {
    fn from(comparison: Comparison<T>) -> Self {
        Self {
            below: comparison.below,
            above: comparison.above,
        }
    }
}

impl<T: JsonSchema> JsonSchema for Comparison<T> {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        format!("{}Comparison", T::schema_name()).into()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let value = generator.subschema_for::<T>();
        schemars::json_schema!({
            "type": "object",
            "description": "What the value must be. Give `below`, `above`, or both for a range; both are exclusive.",
            "properties": {
                "below": value,
                "above": value,
            },
            "additionalProperties": false,
            "anyOf": [{ "required": ["below"] }, { "required": ["above"] }],
        })
    }
}

/// Why a pair of bounds is not an acceptable comparison.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ComparisonError {
    /// Neither bound was given.
    #[error("expected `below`, `above` or both, found neither")]
    Unbounded,
    /// No value can satisfy both bounds.
    #[error(
        "expected `above` to be less than `below`, found above `{above}` and below `{below}`, which nothing can be"
    )]
    EmptyRange {
        /// The lower bound, as written.
        above: String,
        /// The upper bound, as written.
        below: String,
    },
}

impl<T: PartialOrd + fmt::Display> Comparison<T> {
    /// A comparison with at least one bound. Both bounds are exclusive.
    pub fn new(below: Option<T>, above: Option<T>) -> Result<Self, ComparisonError> {
        match (&below, &above) {
            (None, None) => Err(ComparisonError::Unbounded),
            (Some(below), Some(above)) if above >= below => Err(ComparisonError::EmptyRange {
                above: above.to_string(),
                below: below.to_string(),
            }),
            _ => Ok(Self { below, above }),
        }
    }

    /// The value that must not be reached, if any.
    #[cfg(test)]
    pub fn below(&self) -> Option<&T> {
        self.below.as_ref()
    }

    /// The value that must be exceeded, if any.
    #[cfg(test)]
    pub fn above(&self) -> Option<&T> {
        self.above.as_ref()
    }

    /// Whether `value` satisfies every bound.
    pub fn holds(&self, value: &T) -> bool {
        self.below.as_ref().is_none_or(|below| value < below)
            && self.above.as_ref().is_none_or(|above| value > above)
    }
}

impl<T: fmt::Display> fmt::Display for Comparison<T> {
    /// Writes the bounds as words: `below 30GiB`, `above 5GiB and below
    /// 30GiB`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (&self.above, &self.below) {
            (Some(above), Some(below)) => write!(f, "above {above} and below {below}"),
            (Some(above), None) => write!(f, "above {above}"),
            (None, Some(below)) => write!(f, "below {below}"),
            (None, None) => f.write_str("anything"),
        }
    }
}

/// What the machine is running on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum PowerSource {
    /// Mains power, or a machine with no battery.
    Ac,
    /// Its own battery.
    Battery,
}

impl PowerSource {
    const ALL: &'static [(&'static str, PowerSource)] =
        &[("ac", PowerSource::Ac), ("battery", PowerSource::Battery)];

    /// The source as written in the config.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ac => "ac",
            Self::Battery => "battery",
        }
    }
}

impl fmt::Display for PowerSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for PowerSource {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        keyword(deserializer, "power source", Self::ALL)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::test_util::{accept, reject, round_trip};

    fn size(text: &str) -> Bytes {
        text.parse().unwrap()
    }

    #[test]
    fn a_single_fact_loads_and_round_trips() {
        let when: When = accept(r#"{ disk-free = { below = "30GiB" } }"#);
        let disk_free = when.disk_free.as_ref().unwrap();
        assert_eq!(disk_free.path, None);
        assert_eq!(disk_free.range.below(), Some(&size("30GiB")));
        assert_eq!(disk_free.range.above(), None);
        assert_eq!(
            (when.power, &when.any, &when.all, &when.not),
            (None, &None, &None, &None)
        );
        round_trip(&when);

        let power: When = accept(r#"{ power = "ac" }"#);
        assert_eq!(power.power, Some(PowerSource::Ac));
        round_trip(&power);
    }

    #[test]
    fn several_facts_and_every_combinator_load_and_round_trip() {
        let when: When = accept(
            r#"{
                disk-free = { path = "/Volumes/Data", above = "5GiB", below = "30GiB" },
                power = "battery",
                any = [{ power = "ac" }, { disk-free = { below = "1GiB" } }],
                all = [{ disk-free = { below = "30GiB" } }, { disk-free = { path = "~", above = "1GiB" } }],
                not = { not = { power = "ac" } },
            }"#,
        );
        let disk_free = when.disk_free.as_ref().unwrap();
        assert_eq!(
            disk_free.path.as_ref().map(ConfigPath::as_str),
            Some("/Volumes/Data")
        );
        assert_eq!(disk_free.range.to_string(), "above 5GiB and below 30GiB");
        assert_eq!(when.power, Some(PowerSource::Battery));
        assert_eq!(when.any.as_ref().map(Vec::len), Some(2));
        assert_eq!(when.all.as_ref().map(Vec::len), Some(2));
        assert_eq!(
            when.not.as_ref().unwrap().not.as_ref().unwrap().power,
            Some(PowerSource::Ac)
        );
        round_trip(&when);
    }

    #[test]
    fn comparisons_are_exclusive_on_both_sides() {
        let between = Comparison::new(Some(30), Some(5)).unwrap();
        let holds: Vec<bool> = [4, 5, 6, 29, 30, 31]
            .iter()
            .map(|value| between.holds(value))
            .collect();
        assert_eq!(holds, [false, false, true, true, false, false]);
        assert!(Comparison::new(Some(30), None).unwrap().holds(&-100));
        assert!(Comparison::new(None, Some(5)).unwrap().holds(&100));
        assert_eq!(
            Comparison::new(Some(30), None::<i32>).unwrap().to_string(),
            "below 30"
        );
        assert_eq!(
            Comparison::new(None, Some(5)).unwrap().to_string(),
            "above 5"
        );
    }

    #[test]
    fn rejects_an_empty_condition() {
        assert_eq!(
            reject::<When>("{}"),
            "expected a condition such as `{ disk-free = { below = \"30GiB\" } }`, found an empty table"
        );
        assert_eq!(
            reject::<When>("{ any = [] }"),
            "expected at least one condition in `any`, found an empty array"
        );
        assert_eq!(
            reject::<When>("{ all = [] }"),
            "expected at least one condition in `all`, found an empty array"
        );
        assert_eq!(
            reject::<When>("{ not = {} }"),
            "expected a condition such as `{ disk-free = { below = \"30GiB\" } }`, found an empty table"
        );
    }

    #[test]
    fn rejects_unknown_facts_including_facts_about_items() {
        assert_eq!(
            reject::<When>(r#"{ age = { above = "14d" } }"#),
            "unknown field `age`, expected one of `disk-free`, `power`, `any`, `all`, `not`"
        );
        assert_eq!(
            reject::<When>(r#"{ disk_free = { below = "30GiB" } }"#),
            "unknown field `disk_free`, expected one of `disk-free`, `power`, `any`, `all`, `not`"
        );
    }

    #[test]
    fn rejects_expressions_and_other_non_tables() {
        assert_eq!(
            reject::<When>(r#""disk.free < 30GiB""#),
            "invalid type: string \"disk.free < 30GiB\", expected a condition table like `{ disk-free = { below = \"30GiB\" } }`"
        );
        assert_eq!(
            reject::<When>(r#"{ disk-free = "30GiB" }"#),
            "invalid type: string \"30GiB\", expected a test on free space like `{ below = \"30GiB\" }`"
        );
    }

    #[test]
    fn rejects_comparisons_that_cannot_be() {
        assert_eq!(
            reject::<When>("{ disk-free = {} }"),
            "expected `below`, `above` or both, found neither"
        );
        assert_eq!(
            reject::<When>(r#"{ disk-free = { path = "~" } }"#),
            "expected `below`, `above` or both, found neither"
        );
        assert_eq!(
            reject::<When>(r#"{ disk-free = { above = "50GiB", below = "30GiB" } }"#),
            "expected `above` to be less than `below`, found above `50GiB` and below `30GiB`, which nothing can be"
        );
        assert_eq!(
            reject::<When>(r#"{ disk-free = { above = "30GiB", below = "30GiB" } }"#),
            "expected `above` to be less than `below`, found above `30GiB` and below `30GiB`, which nothing can be"
        );
    }

    #[test]
    fn rejects_the_wrong_unit_and_unknown_keys_in_a_fact() {
        assert_eq!(
            reject::<When>(r#"{ disk-free = { below = "10m" } }"#),
            "expected a size like `30GiB` or `500MB`, found `10m`"
        );
        assert_eq!(
            reject::<When>(r#"{ disk-free = { less-than = "30GiB" } }"#),
            "unknown field `less-than`, expected one of `path`, `below`, `above`"
        );
        assert_eq!(
            reject::<When>(r#"{ disk-free = { path = "Data", below = "30GiB" } }"#),
            "expected an absolute path or one starting with `~/`, found `Data`"
        );
    }

    #[test]
    fn rejects_unknown_power_sources() {
        assert_eq!(
            reject::<When>(r#"{ power = "mains" }"#),
            "unknown power source `mains`, expected one of `ac`, `battery`"
        );
        assert_eq!(
            reject::<When>("{ power = true }"),
            "invalid type: boolean `true`, expected one of `ac`, `battery`"
        );
    }
}
