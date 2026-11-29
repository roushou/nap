//! Applying a rule's action to several items in turn.

use std::fmt;

use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};

use super::condition::{Comparison, When};
use super::de::keyword;
use super::duration::Age;
use super::path::{ConfigPath, EntryName, RelativePath};
use super::size::Bytes;

/// Runs the rule's action once in each of several directories.
///
/// ```toml
/// for-each = {
///   dir = { under = "~/code", containing = "Cargo.toml" },
///   measure = "target",
///   where = { size = { above = "1GiB" }, age = { above = "14d" } },
///   first = "largest",
///   until = { disk-free = { above = "50GiB" } },
/// }
/// ```
///
/// The action runs with each item as its working directory, one item at a
/// time. Nothing in the action names the item; its path is also available
/// to the command as the environment variable `NAP_ITEM`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(
    expecting = "a `for-each` table like `{ dir = { under = \"~/code\", containing = \"Cargo.toml\" } }`"
)]
pub struct ForEach {
    /// Where the items come from: directories that contain a named entry.
    pub dir: DirSource,
    /// A path inside each item that `size`, `age` and `first` look at. The
    /// item itself if left out. Items without this path are passed over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "RelativePath")]
    pub measure: Option<RelativePath>,
    /// What must be true of an item for the action to run in it.
    #[serde(default, rename = "where", skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Where")]
    pub filter: Option<Where>,
    /// Which items come first. Ordered by path if left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "First")]
    pub first: Option<First>,
    /// Stop going through the items once this holds. Checked before each
    /// item. Facts about the machine, as in `when`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "When")]
    pub until: Option<When>,
}

/// Directories found by searching under a root for ones that contain an
/// entry with a given name.
///
/// The search does not follow symlinks, does not enter hidden directories,
/// and does not look inside a directory that has already matched, so a
/// project with nested members is one item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(
    expecting = "a source of directories like `{ under = \"~/code\", containing = \"Cargo.toml\" }`"
)]
pub struct DirSource {
    /// The directory to search.
    pub under: ConfigPath,
    /// The name of a file or directory that marks an item, such as
    /// `Cargo.toml`, `package.json` or `.git`.
    pub containing: EntryName,
}

/// What must be true of an item.
///
/// A table of facts about the item's measured path. Every fact named must
/// hold. `any`, `all` and `not` combine further tables of the same shape.
// The mirror image of `When`: facts about one item only. Facts about the
// machine are a separate type, so using one here is an unknown key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawWhere", into = "RawWhere")]
pub struct Where {
    /// The total size of everything under the measured path.
    pub size: Option<Comparison<Bytes>>,
    /// How long ago anything under the measured path was last modified.
    pub age: Option<Comparison<Age>>,
    /// At least one of these must hold.
    pub any: Option<Vec<Where>>,
    /// Every one of these must hold. Only needed to test one fact twice.
    pub all: Option<Vec<Where>>,
    /// This must not hold.
    pub not: Option<Box<Where>>,
}

/// Why a table is not an acceptable item condition.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WhereError {
    /// The table names no fact and combines nothing.
    #[error(
        "expected a condition on items such as `{{ size = {{ above = \"1GiB\" }} }}`, found an empty table"
    )]
    Empty,
    /// `any` or `all` holds no conditions.
    #[error("expected at least one condition in `{0}`, found an empty array")]
    EmptyGroup(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[serde(expecting = "a condition on items like `{ size = { above = \"1GiB\" } }`")]
#[schemars(rename = "Where", extend("minProperties" = 1))]
/// What must be true of an item. Every fact named in the table must hold;
/// `any`, `all` and `not` combine tables.
struct RawWhere {
    /// The total size of everything under the measured path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Comparison<Bytes>")]
    size: Option<Comparison<Bytes>>,
    /// How long ago anything under the measured path was last modified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Comparison<Age>")]
    age: Option<Comparison<Age>>,
    /// At least one of these conditions must hold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<Where>", length(min = 1))]
    any: Option<Vec<Where>>,
    /// Every one of these conditions must hold. Only needed to test the
    /// same fact twice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Vec<Where>", length(min = 1))]
    all: Option<Vec<Where>>,
    /// This condition must not hold.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Where")]
    not: Option<Box<Where>>,
}

impl TryFrom<RawWhere> for Where {
    type Error = WhereError;

    fn try_from(raw: RawWhere) -> Result<Self, Self::Error> {
        let RawWhere {
            size,
            age,
            any,
            all,
            not,
        } = raw;
        if size.is_none() && age.is_none() && any.is_none() && all.is_none() && not.is_none() {
            return Err(WhereError::Empty);
        }
        for (name, group) in [("any", &any), ("all", &all)] {
            if group.as_ref().is_some_and(Vec::is_empty) {
                return Err(WhereError::EmptyGroup(name));
            }
        }
        Ok(Self {
            size,
            age,
            any,
            all,
            not,
        })
    }
}

impl From<Where> for RawWhere {
    fn from(filter: Where) -> Self {
        let Where {
            size,
            age,
            any,
            all,
            not,
        } = filter;
        Self {
            size,
            age,
            any,
            all,
            not,
        }
    }
}

impl JsonSchema for Where {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        RawWhere::schema_name()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        RawWhere::json_schema(generator)
    }
}

/// Which items come first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum First {
    /// The biggest measured path first.
    Largest,
    /// The smallest measured path first.
    Smallest,
    /// The longest-untouched measured path first.
    Oldest,
    /// The most recently modified measured path first.
    Newest,
}

impl First {
    const ALL: &'static [(&'static str, First)] = &[
        ("largest", First::Largest),
        ("smallest", First::Smallest),
        ("oldest", First::Oldest),
        ("newest", First::Newest),
    ];

    /// The order as written in the config.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Largest => "largest",
            Self::Smallest => "smallest",
            Self::Oldest => "oldest",
            Self::Newest => "newest",
        }
    }
}

impl fmt::Display for First {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for First {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        keyword(deserializer, "order", Self::ALL)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::test_util::{accept, reject, round_trip};

    #[test]
    fn the_smallest_for_each_is_just_a_source() {
        let for_each: ForEach =
            accept(r#"{ dir = { under = "~/code", containing = "Cargo.toml" } }"#);
        assert_eq!(for_each.dir.under.as_str(), "~/code");
        assert_eq!(for_each.dir.containing.as_str(), "Cargo.toml");
        assert_eq!(
            (
                &for_each.measure,
                &for_each.filter,
                &for_each.first,
                &for_each.until
            ),
            (&None, &None, &None, &None)
        );
        round_trip(&for_each);
    }

    #[test]
    fn every_key_loads_and_round_trips() {
        let for_each: ForEach = accept(
            r#"{
                dir = { under = "~/code", containing = "Cargo.toml" },
                measure = "target",
                where = { size = { above = "1GiB" }, age = { above = "14d", below = "52w" }, not = { any = [{ size = { below = "1KiB" } }] } },
                first = "largest",
                until = { disk-free = { above = "50GiB" } },
            }"#,
        );
        assert_eq!(
            for_each.measure.as_ref().map(RelativePath::as_str),
            Some("target")
        );
        let filter = for_each.filter.as_ref().unwrap();
        assert_eq!(filter.size.unwrap().to_string(), "above 1GiB");
        assert_eq!(filter.age.unwrap().to_string(), "above 14d and below 364d");
        assert_eq!(for_each.first, Some(First::Largest));
        assert!(for_each.until.as_ref().unwrap().disk_free.is_some());
        round_trip(&for_each);

        for (text, first) in [
            ("largest", First::Largest),
            ("smallest", First::Smallest),
            ("oldest", First::Oldest),
            ("newest", First::Newest),
        ] {
            assert_eq!(accept::<First>(&format!("{text:?}")), first);
            round_trip(&first);
        }
    }

    #[test]
    fn rejects_a_for_each_without_a_source_or_with_unknown_keys() {
        assert_eq!(
            reject::<ForEach>(r#"{ measure = "target" }"#),
            "missing field `dir`"
        );
        assert_eq!(
            reject::<ForEach>(
                r#"{ dir = { under = "~/code", containing = "Cargo.toml" }, limit = 5 }"#
            ),
            "unknown field `limit`, expected one of `dir`, `measure`, `where`, `first`, `until`"
        );
        assert_eq!(
            reject::<ForEach>(r#"{ dir = { under = "~/code" } }"#),
            "missing field `containing`"
        );
        assert_eq!(
            reject::<ForEach>(r#"{ dir = "~/code/*" }"#),
            "invalid type: string \"~/code/*\", expected a source of directories like `{ under = \"~/code\", containing = \"Cargo.toml\" }`"
        );
    }

    #[test]
    fn rejects_paths_of_the_wrong_kind() {
        let with = |key: &str, value: &str| {
            let dir = r#"dir = { under = "~/code", containing = "Cargo.toml" }"#;
            reject::<ForEach>(&format!("{{ {dir}, {key} = {value} }}"))
        };
        assert_eq!(
            with("measure", r#""/target""#),
            "expected a path inside the item like `target` or `build/out`, found `/target`"
        );
        assert_eq!(
            with("measure", r#""../shared""#),
            "expected a path inside the item like `target` or `build/out`, found `../shared`"
        );
        assert_eq!(
            reject::<ForEach>(r#"{ dir = { under = "code", containing = "Cargo.toml" } }"#),
            "expected an absolute path or one starting with `~/`, found `code`"
        );
        assert_eq!(
            reject::<ForEach>(r#"{ dir = { under = "~/code", containing = "src/main.rs" } }"#),
            "expected the name of a file or directory like `Cargo.toml`, found `src/main.rs`"
        );
    }

    #[test]
    fn item_facts_and_machine_facts_do_not_mix() {
        let dir = r#"dir = { under = "~/code", containing = "Cargo.toml" }"#;
        assert_eq!(
            reject::<ForEach>(&format!(
                r#"{{ {dir}, where = {{ disk-free = {{ below = "30GiB" }} }} }}"#
            )),
            "unknown field `disk-free`, expected one of `size`, `age`, `any`, `all`, `not`"
        );
        assert_eq!(
            reject::<ForEach>(&format!(
                r#"{{ {dir}, until = {{ size = {{ above = "1GiB" }} }} }}"#
            )),
            "unknown field `size`, expected one of `disk-free`, `power`, `any`, `all`, `not`"
        );
    }

    #[test]
    fn item_facts_are_typed() {
        assert_eq!(
            reject::<Where>(r#"{ age = { above = "1GiB" } }"#),
            "expected a duration like `6h` or `1h 30m`, found `1GiB`"
        );
        assert_eq!(
            reject::<Where>(r#"{ size = { above = "14d" } }"#),
            "expected a size like `30GiB` or `500MB`, found `14d`"
        );
        assert_eq!(
            reject::<Where>("{ size = {} }"),
            "expected `below`, `above` or both, found neither"
        );
        assert_eq!(
            reject::<Where>(r#"{ size = { over = "1GiB" } }"#),
            "unknown field `over`, expected `below` or `above`"
        );
        assert_eq!(
            reject::<Where>(r#"{ size = "1GiB" }"#),
            "invalid type: string \"1GiB\", expected a comparison like `{ above = \"...\" }` or `{ below = \"...\" }`"
        );
        assert_eq!(
            reject::<Where>("{}"),
            "expected a condition on items such as `{ size = { above = \"1GiB\" } }`, found an empty table"
        );
        assert_eq!(
            reject::<Where>("{ any = [] }"),
            "expected at least one condition in `any`, found an empty array"
        );
    }

    #[test]
    fn rejects_unknown_orders() {
        assert_eq!(
            reject::<First>(r#""biggest""#),
            "unknown order `biggest`, expected one of `largest`, `smallest`, `oldest`, `newest`"
        );
    }
}
