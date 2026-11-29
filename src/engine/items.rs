//! Finding the items a `for-each` rule applies to.

use std::cmp::Reverse;
use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::Timestamp;

use crate::manifest::{Age, Bytes, First, ForEach, Where};

/// Finds and measures directories. Implemented per platform.
///
/// Like [`Facts`], this only looks, so a dry run uses the real thing; it is
/// a trait so that tests can supply the answers.
///
/// [`Facts`]: super::Facts
pub trait Items {
    /// The directories under `under` that contain an entry named
    /// `containing`.
    fn find(&mut self, under: &Path, containing: &str) -> Result<Vec<PathBuf>, ItemError>;

    /// The total size of everything under `path` and when any of it was
    /// last modified, or `None` if there is nothing at `path`.
    fn measure(&mut self, path: &Path) -> Result<Option<Measured>, ItemError>;
}

/// What measuring a path found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Measured {
    /// The total size of everything under the path.
    pub size: Bytes,
    /// The latest modification time of anything under the path.
    pub modified: Timestamp,
}

/// Items could not be found or measured.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("cannot {action}: {detail}")]
pub struct ItemError {
    /// What was being attempted, as it should read after "cannot": "search
    /// `/home/nap/code`".
    pub action: String,
    /// What went wrong.
    pub detail: String,
}

/// The items a rule would act on, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    /// How many directories the source found.
    pub found: usize,
    /// How many of those had nothing at the `measure` path.
    pub unmeasured: usize,
    /// The items that satisfy `where`, in the order they would be visited.
    pub selected: Vec<Candidate>,
}

/// One item, with what was measured.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// The item: a directory.
    pub path: PathBuf,
    /// The total size of its measured path.
    pub size: Bytes,
    /// How long ago anything under its measured path was modified.
    pub age: Duration,
}

/// Finds the items `for_each` names, measures them, keeps those that
/// satisfy `where`, and orders them. Changes nothing.
pub fn select(
    for_each: &ForEach,
    home: Option<&Path>,
    now: Timestamp,
    items: &mut dyn Items,
) -> Result<Selection, ItemError> {
    let under = for_each.dir.under.expand(home).map_err(|error| ItemError {
        action: format!("search `{}`", for_each.dir.under),
        detail: error.to_string(),
    })?;
    let mut found = items.find(&under, for_each.dir.containing.as_str())?;
    found.sort();

    let mut selection = Selection {
        found: found.len(),
        unmeasured: 0,
        selected: Vec::new(),
    };
    for path in found {
        let measured_path = match &for_each.measure {
            Some(inside) => path.join(inside.as_str()),
            None => path.clone(),
        };
        let Some(measured) = items.measure(&measured_path)? else {
            selection.unmeasured += 1;
            continue;
        };
        // A modification time in the future means a clock was wrong at some
        // point; call it "just now".
        let age =
            Duration::try_from(now.duration_since(measured.modified)).unwrap_or(Duration::ZERO);
        let candidate = Candidate {
            path,
            size: measured.size,
            age,
        };
        if for_each
            .filter
            .as_ref()
            .is_none_or(|filter| satisfies(&candidate, filter))
        {
            selection.selected.push(candidate);
        }
    }

    // Stable sorts, so items that tie stay in path order.
    match for_each.first {
        None => {}
        Some(First::Largest) => selection.selected.sort_by_key(|item| Reverse(item.size)),
        Some(First::Smallest) => selection.selected.sort_by_key(|item| item.size),
        Some(First::Oldest) => selection.selected.sort_by_key(|item| Reverse(item.age)),
        Some(First::Newest) => selection.selected.sort_by_key(|item| item.age),
    }
    Ok(selection)
}

fn satisfies(candidate: &Candidate, filter: &Where) -> bool {
    filter.size.is_none_or(|size| size.holds(&candidate.size))
        && filter
            .age
            .is_none_or(|age| age.holds(&Age::new(candidate.age)))
        && filter
            .any
            .as_ref()
            .is_none_or(|any| any.iter().any(|filter| satisfies(candidate, filter)))
        && filter
            .all
            .as_ref()
            .is_none_or(|all| all.iter().all(|filter| satisfies(candidate, filter)))
        && filter
            .not
            .as_ref()
            .is_none_or(|not| !satisfies(candidate, not))
}

#[cfg(test)]
pub(crate) mod testing {
    use std::collections::BTreeMap;

    use super::*;

    /// A made-up file system: which directories a search finds, and what
    /// measuring each path returns.
    #[derive(Default)]
    pub(crate) struct FixedItems {
        pub(crate) found: Vec<PathBuf>,
        pub(crate) measured: BTreeMap<PathBuf, Measured>,
        pub(crate) searched: Vec<String>,
    }

    impl FixedItems {
        /// Projects under `/home/nap/code`, each with a `target` of the
        /// given size in GiB, last modified the given number of days before
        /// 28 November 2026.
        pub(crate) fn projects(projects: &[(&str, u64, i64)]) -> Self {
            let mut items = Self::default();
            for (name, gib, days_old) in projects {
                let path = PathBuf::from(format!("/home/nap/code/{name}"));
                let modified = now() - jiff::SignedDuration::from_hours(24 * days_old);
                items.measured.insert(
                    path.join("target"),
                    Measured {
                        size: Bytes::new(gib << 30),
                        modified,
                    },
                );
                items.measured.insert(
                    path.clone(),
                    Measured {
                        size: Bytes::new((gib << 30) + 1000),
                        modified,
                    },
                );
                items.found.push(path);
            }
            items
        }
    }

    pub(crate) fn now() -> Timestamp {
        "2026-11-28T18:22:03Z".parse().unwrap()
    }

    impl Items for FixedItems {
        fn find(&mut self, under: &Path, containing: &str) -> Result<Vec<PathBuf>, ItemError> {
            self.searched
                .push(format!("{} for {containing}", under.display()));
            if under == Path::new("/home/nap/gone") {
                return Err(ItemError {
                    action: "search `/home/nap/gone`".to_owned(),
                    detail: "No such file or directory".to_owned(),
                });
            }
            Ok(self.found.clone())
        }

        fn measure(&mut self, path: &Path) -> Result<Option<Measured>, ItemError> {
            Ok(self.measured.get(path).copied())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{FixedItems, now};
    use super::*;

    fn for_each(body: &str) -> ForEach {
        let config = format!(
            "[[rule]]\nname = \"r\"\ntrigger = \"manual\"\nfor-each = {{ {body} }}\naction = {{ exec = [\"true\"] }}\n"
        );
        let mut rules = crate::manifest::load_str("nap.toml", config)
            .unwrap()
            .into_config()
            .rules;
        rules.remove(0).for_each.unwrap()
    }

    const DIR: &str = r#"dir = { under = "~/code", containing = "Cargo.toml" }"#;

    fn names(selection: &Selection) -> Vec<&str> {
        selection
            .selected
            .iter()
            .map(|item| item.path.file_name().unwrap().to_str().unwrap())
            .collect()
    }

    fn projects() -> FixedItems {
        // name, size of target in GiB, days since target was touched
        FixedItems::projects(&[
            ("delta", 4, 30),
            ("alpha", 2, 20),
            ("charlie", 9, 3),
            ("bravo", 1, 60),
        ])
    }

    fn select_with(body: &str, items: &mut FixedItems) -> Selection {
        select(&for_each(body), Some(Path::new("/home/nap")), now(), items).unwrap()
    }

    #[test]
    fn items_are_the_directories_the_source_finds_in_path_order() {
        let mut items = projects();
        let selection = select_with(DIR, &mut items);
        assert_eq!(names(&selection), ["alpha", "bravo", "charlie", "delta"]);
        assert_eq!((selection.found, selection.unmeasured), (4, 0));
        assert_eq!(items.searched, ["/home/nap/code for Cargo.toml"]);
    }

    #[test]
    fn measure_says_which_path_inside_the_item_is_sized_and_dated() {
        let mut items = projects();
        let whole = select_with(DIR, &mut items);
        assert_eq!(whole.selected[0].size, Bytes::new((2 << 30) + 1000));

        let target = select_with(&format!("{DIR}, measure = \"target\""), &mut items);
        assert_eq!(target.selected[0].size, Bytes::new(2 << 30));
        assert_eq!(target.selected[0].age, Duration::from_secs(20 * 86_400));
    }

    #[test]
    fn items_without_the_measured_path_are_passed_over() {
        let mut items = projects();
        items
            .measured
            .remove(Path::new("/home/nap/code/bravo/target"));
        let selection = select_with(&format!("{DIR}, measure = \"target\""), &mut items);
        assert_eq!(names(&selection), ["alpha", "charlie", "delta"]);
        assert_eq!((selection.found, selection.unmeasured), (4, 1));
    }

    #[test]
    fn where_keeps_the_items_that_satisfy_every_fact() {
        let mut items = projects();
        let body = format!(
            "{DIR}, measure = \"target\", where = {{ size = {{ above = \"1GiB\" }}, age = {{ above = \"14d\" }} }}"
        );
        // bravo is not above 1GiB; charlie was touched three days ago.
        assert_eq!(names(&select_with(&body, &mut items)), ["alpha", "delta"]);

        let either = format!(
            "{DIR}, measure = \"target\", where = {{ any = [{{ size = {{ above = \"8GiB\" }} }}, {{ age = {{ above = \"50d\" }} }}] }}"
        );
        assert_eq!(
            names(&select_with(&either, &mut items)),
            ["bravo", "charlie"]
        );

        let negated = format!(
            "{DIR}, measure = \"target\", where = {{ not = {{ size = {{ below = \"4GiB\" }} }} }}"
        );
        assert_eq!(
            names(&select_with(&negated, &mut items)),
            ["charlie", "delta"]
        );
    }

    #[test]
    fn first_orders_the_items() {
        let mut items = projects();
        let ordered = |first: &str, items: &mut FixedItems| {
            let selection = select_with(
                &format!("{DIR}, measure = \"target\", first = \"{first}\""),
                items,
            );
            names(&selection)
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ordered("largest", &mut items),
            ["charlie", "delta", "alpha", "bravo"]
        );
        assert_eq!(
            ordered("smallest", &mut items),
            ["bravo", "alpha", "delta", "charlie"]
        );
        assert_eq!(
            ordered("oldest", &mut items),
            ["bravo", "delta", "alpha", "charlie"]
        );
        assert_eq!(
            ordered("newest", &mut items),
            ["charlie", "alpha", "delta", "bravo"]
        );
    }

    #[test]
    fn ties_stay_in_path_order() {
        let mut items = FixedItems::projects(&[("zulu", 2, 10), ("alpha", 2, 10), ("mike", 2, 10)]);
        let selection = select_with(&format!("{DIR}, first = \"largest\""), &mut items);
        assert_eq!(names(&selection), ["alpha", "mike", "zulu"]);
    }

    #[test]
    fn a_modification_time_in_the_future_counts_as_just_now() {
        let mut items = FixedItems::projects(&[("ahead", 2, -5)]);
        let selection = select_with(DIR, &mut items);
        assert_eq!(selection.selected[0].age, Duration::ZERO);
    }

    #[test]
    fn a_search_that_fails_is_an_error() {
        let mut items = projects();
        let gone = for_each(r#"dir = { under = "~/gone", containing = "Cargo.toml" }"#);
        let error = select(&gone, Some(Path::new("/home/nap")), now(), &mut items).unwrap_err();
        assert_eq!(
            error.to_string(),
            "cannot search `/home/nap/gone`: No such file or directory"
        );

        let error = select(&for_each(DIR), None, now(), &mut items).unwrap_err();
        assert_eq!(
            error.to_string(),
            "cannot search `~/code`: cannot expand `~`: the home directory is unknown"
        );
    }
}
