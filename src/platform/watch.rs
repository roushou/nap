//! Noticing changes under watched paths.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};

/// Watches directories, and everything below them, for changes.
///
/// Uses FSEvents on macOS and inotify on Linux, through the `notify` crate.
/// Reading a file is not a change; creating, writing, renaming and removing
/// are.
pub struct FsWatcher {
    watcher: RecommendedWatcher,
    roots: Arc<Mutex<Vec<Root>>>,
}

/// A watched path: as the caller named it, and as the system reports it
/// (symlinks resolved), which is the form changes arrive in.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Root {
    named: PathBuf,
    resolved: PathBuf,
}

impl FsWatcher {
    /// A watcher that calls `on_change` with the watched paths (as they were
    /// named to [`FsWatcher::set_paths`]) under which something changed.
    /// The callback runs on the watcher's own thread.
    pub fn new(on_change: impl Fn(BTreeSet<PathBuf>) + Send + 'static) -> Result<Self, String> {
        let roots: Arc<Mutex<Vec<Root>>> = Arc::default();
        let known = Arc::clone(&roots);
        let handler = move |event: notify::Result<Event>| {
            let Ok(event) = event else { return };
            if event.kind.is_access() {
                return;
            }
            let known = known.lock().unwrap_or_else(PoisonError::into_inner);
            let changed: BTreeSet<PathBuf> = known
                .iter()
                .filter(|root| {
                    event
                        .paths
                        .iter()
                        .any(|path| path.starts_with(&root.resolved))
                })
                .map(|root| root.named.clone())
                .collect();
            drop(known);
            if !changed.is_empty() {
                on_change(changed);
            }
        };
        let watcher = notify::recommended_watcher(handler).map_err(|error| error.to_string())?;
        Ok(Self { watcher, roots })
    }

    /// Makes `paths` the set of watched paths, dropping any others. Returns
    /// the paths that could not be watched, each with the reason.
    pub fn set_paths(&mut self, paths: &BTreeSet<PathBuf>) -> Vec<(PathBuf, String)> {
        let mut roots = self.roots.lock().unwrap_or_else(PoisonError::into_inner);
        let mut failed = Vec::new();

        let (kept, dropped): (Vec<Root>, Vec<Root>) = roots
            .drain(..)
            .partition(|root| paths.contains(&root.named));
        for root in dropped {
            // Fails only if the path is already gone, which is fine.
            let _ = self.watcher.unwatch(&root.resolved);
        }
        *roots = kept;

        for path in paths {
            if roots.iter().any(|root| &root.named == path) {
                continue;
            }
            match watch(&mut self.watcher, path) {
                Ok(resolved) => roots.push(Root {
                    named: path.clone(),
                    resolved,
                }),
                Err(reason) => failed.push((path.clone(), reason)),
            }
        }
        failed
    }
}

fn watch(watcher: &mut RecommendedWatcher, path: &Path) -> Result<PathBuf, String> {
    let resolved = path.canonicalize().map_err(|error| error.to_string())?;
    watcher
        .watch(&resolved, RecursiveMode::Recursive)
        .map_err(|error| error.to_string())?;
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::mpsc;
    use std::time::Duration;

    use tempfile::TempDir;

    use super::*;

    const SOON: Duration = Duration::from_secs(10);
    const A_WHILE: Duration = Duration::from_millis(1500);

    fn watcher() -> (FsWatcher, mpsc::Receiver<BTreeSet<PathBuf>>) {
        let (sender, receiver) = mpsc::channel();
        let watcher = FsWatcher::new(move |changed| {
            let _ = sender.send(changed);
        })
        .unwrap();
        (watcher, receiver)
    }

    /// Lets the watcher settle and forgets what it has reported so far, such
    /// as the creation of the directories being watched.
    fn settle(changes: &mpsc::Receiver<BTreeSet<PathBuf>>) {
        while changes.recv_timeout(A_WHILE).is_ok() {}
    }

    #[test]
    fn reports_changes_deep_inside_a_watched_directory() {
        let directory = TempDir::new().unwrap();
        let inbox = directory.path().join("inbox");
        fs::create_dir_all(inbox.join("deep/er")).unwrap();
        let (mut watcher, changes) = watcher();
        assert_eq!(watcher.set_paths(&BTreeSet::from([inbox.clone()])), []);
        settle(&changes);

        fs::write(inbox.join("deep/er/file.txt"), "hello").unwrap();
        assert_eq!(changes.recv_timeout(SOON).unwrap(), BTreeSet::from([inbox]));
    }

    #[test]
    fn says_which_watched_path_changed_and_ignores_the_rest() {
        let directory = TempDir::new().unwrap();
        let (one, two, other) = (
            directory.path().join("one"),
            directory.path().join("two"),
            directory.path().join("other"),
        );
        for path in [&one, &two, &other] {
            fs::create_dir(path).unwrap();
        }
        let (mut watcher, changes) = watcher();
        assert_eq!(
            watcher.set_paths(&BTreeSet::from([one.clone(), two.clone()])),
            []
        );
        settle(&changes);

        fs::write(other.join("file"), "").unwrap();
        assert!(
            changes.recv_timeout(A_WHILE).is_err(),
            "a change outside the watched paths was reported"
        );

        fs::write(two.join("file"), "").unwrap();
        assert_eq!(changes.recv_timeout(SOON).unwrap(), BTreeSet::from([two]));
    }

    #[test]
    fn stops_reporting_paths_that_are_no_longer_watched() {
        let directory = TempDir::new().unwrap();
        let (one, two) = (directory.path().join("one"), directory.path().join("two"));
        fs::create_dir(&one).unwrap();
        fs::create_dir(&two).unwrap();
        let (mut watcher, changes) = watcher();
        watcher.set_paths(&BTreeSet::from([one.clone(), two.clone()]));
        assert_eq!(watcher.set_paths(&BTreeSet::from([two.clone()])), []);
        settle(&changes);

        fs::write(one.join("file"), "").unwrap();
        assert!(
            changes.recv_timeout(A_WHILE).is_err(),
            "a change under an unwatched path was reported"
        );
        fs::write(two.join("file"), "").unwrap();
        assert_eq!(changes.recv_timeout(SOON).unwrap(), BTreeSet::from([two]));
    }

    #[test]
    fn reports_paths_that_cannot_be_watched() {
        let directory = TempDir::new().unwrap();
        let missing = directory.path().join("missing");
        let (mut watcher, _changes) = watcher();
        let failed = watcher.set_paths(&BTreeSet::from([
            missing.clone(),
            directory.path().to_owned(),
        ]));
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].0, missing);
        assert!(
            failed[0].1.contains("No such file"),
            "unexpected reason: {}",
            failed[0].1
        );
    }
}
