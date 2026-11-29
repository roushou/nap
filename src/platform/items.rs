//! Finding and measuring directories on the real file system.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use jiff::Timestamp;

use crate::engine::{ItemError, Items, Measured};
use crate::manifest::Bytes;

/// The real file system, read only.
///
/// Symlinks are never followed, so a search cannot loop or wander outside
/// the directory it was given, and a link is never counted as what it
/// points to.
#[derive(Debug, Clone, Copy, Default)]
pub struct FsItems;

impl Items for FsItems {
    fn find(&mut self, under: &Path, containing: &str) -> Result<Vec<PathBuf>, ItemError> {
        // The root has to be readable; deeper directories that are not are
        // simply passed over.
        fs::read_dir(under).map_err(|error| ItemError {
            action: format!("search `{}`", under.display()),
            detail: error.to_string(),
        })?;

        let mut found = Vec::new();
        let mut pending = vec![under.to_owned()];
        while let Some(directory) = pending.pop() {
            if directory.join(containing).symlink_metadata().is_ok() {
                // An item. Whatever is nested inside belongs to it.
                found.push(directory);
                continue;
            }
            let Ok(entries) = fs::read_dir(&directory) else {
                continue;
            };
            for entry in entries.flatten() {
                let hidden = entry.file_name().as_encoded_bytes().first() == Some(&b'.');
                if !hidden && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    pending.push(entry.path());
                }
            }
        }
        found.sort();
        Ok(found)
    }

    fn measure(&mut self, path: &Path) -> Result<Option<Measured>, ItemError> {
        let root = match path.symlink_metadata() {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(ItemError {
                    action: format!("measure `{}`", path.display()),
                    detail: error.to_string(),
                });
            }
        };

        let mut size = if root.is_file() { root.len() } else { 0 };
        let mut modified = root.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        let mut pending = if root.is_dir() {
            vec![path.to_owned()]
        } else {
            Vec::new()
        };
        while let Some(directory) = pending.pop() {
            let Ok(entries) = fs::read_dir(&directory) else {
                continue;
            };
            for entry in entries.flatten() {
                // `DirEntry::metadata` does not follow symlinks.
                let Ok(metadata) = entry.metadata() else {
                    continue;
                };
                if metadata.is_file() {
                    size = size.saturating_add(metadata.len());
                } else if metadata.is_dir() {
                    pending.push(entry.path());
                }
                if let Ok(entry_modified) = metadata.modified() {
                    modified = modified.max(entry_modified);
                }
            }
        }

        let modified = Timestamp::try_from(modified).map_err(|error| ItemError {
            action: format!("measure `{}`", path.display()),
            detail: error.to_string(),
        })?;
        Ok(Some(Measured {
            size: Bytes::new(size),
            modified,
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::os::unix::fs::symlink;
    use std::time::Duration;

    use tempfile::TempDir;

    use super::*;

    /// A directory tree built from paths: one ending in `/` is a directory,
    /// anything else a file with the given content.
    fn tree(entries: &[(&str, &str)]) -> (TempDir, PathBuf) {
        let directory = TempDir::new().unwrap();
        // Resolve symlinks (`/var` on macOS) so paths compare equal.
        let root = directory.path().canonicalize().unwrap();
        for (path, content) in entries {
            let full = root.join(path);
            if path.ends_with('/') {
                fs::create_dir_all(&full).unwrap();
            } else {
                fs::create_dir_all(full.parent().unwrap()).unwrap();
                fs::write(&full, content).unwrap();
            }
        }
        (directory, root)
    }

    fn find(root: &Path, containing: &str) -> Vec<String> {
        let found = FsItems.find(root, containing).unwrap();
        found
            .iter()
            .map(|path| {
                path.strip_prefix(root)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_owned()
            })
            .collect()
    }

    #[test]
    fn finds_directories_at_any_depth_that_contain_the_entry() {
        let (_keep, root) = tree(&[
            ("alpha/Cargo.toml", ""),
            ("org/bravo/Cargo.toml", ""),
            ("org/deep/er/charlie/Cargo.toml", ""),
            ("not-a-project/README.md", ""),
            ("empty/", ""),
        ]);
        assert_eq!(
            find(&root, "Cargo.toml"),
            ["alpha", "org/bravo", "org/deep/er/charlie"]
        );
        assert_eq!(find(&root, "package.json"), Vec::<String>::new());
    }

    #[test]
    fn the_entry_may_be_a_directory_and_may_be_hidden() {
        let (_keep, root) = tree(&[
            ("repo/.git/", ""),
            ("repo/src/main.rs", ""),
            ("other/file", ""),
        ]);
        assert_eq!(find(&root, ".git"), ["repo"]);
    }

    #[test]
    fn does_not_look_inside_a_directory_that_matched() {
        let (_keep, root) = tree(&[
            ("workspace/Cargo.toml", ""),
            ("workspace/crates/member/Cargo.toml", ""),
            ("workspace/target/package/vendored/Cargo.toml", ""),
        ]);
        assert_eq!(find(&root, "Cargo.toml"), ["workspace"]);
    }

    #[test]
    fn does_not_enter_hidden_directories_or_follow_symlinks() {
        let (_keep, root) = tree(&[
            ("real/Cargo.toml", ""),
            (".cache/checkout/Cargo.toml", ""),
            ("visible/.hidden/Cargo.toml", ""),
            ("elsewhere/", ""),
        ]);
        symlink(root.join("real"), root.join("elsewhere/link-to-real")).unwrap();
        symlink(&root, root.join("elsewhere/loop")).unwrap();
        assert_eq!(find(&root, "Cargo.toml"), ["real"]);
    }

    #[test]
    fn the_root_itself_can_be_the_item() {
        let (_keep, root) = tree(&[("Cargo.toml", ""), ("member/Cargo.toml", "")]);
        assert_eq!(find(&root, "Cargo.toml"), [""]);
    }

    #[test]
    fn a_root_that_cannot_be_read_is_an_error() {
        let error = FsItems
            .find(Path::new("/nonexistent/nap/code"), "Cargo.toml")
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "cannot search `/nonexistent/nap/code`: No such file or directory (os error 2)"
        );
    }

    fn set_modified(path: &Path, seconds_ago: u64) -> SystemTime {
        let time = SystemTime::now() - Duration::from_secs(seconds_ago);
        // Whole seconds, so the comparison below is exact on any file system.
        let since_epoch = time
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(since_epoch);
        File::open(path).unwrap().set_modified(time).unwrap();
        time
    }

    #[test]
    fn measures_the_total_size_and_the_latest_change_under_a_directory() {
        let (_keep, root) = tree(&[
            ("target/debug/app", "0123456789"),
            ("target/debug/deps/lib.rlib", "01234"),
            ("target/.fingerprint/x", "012"),
            ("target/empty/", ""),
        ]);
        // Make everything old, then one deep file recent.
        for path in [
            "target",
            "target/debug",
            "target/debug/deps",
            "target/.fingerprint",
            "target/empty",
        ] {
            set_modified(&root.join(path), 1_000_000);
        }
        for path in ["target/debug/app", "target/.fingerprint/x"] {
            set_modified(&root.join(path), 1_000_000);
        }
        let newest = set_modified(&root.join("target/debug/deps/lib.rlib"), 500);

        let measured = FsItems.measure(&root.join("target")).unwrap().unwrap();
        assert_eq!(measured.size, Bytes::new(18));
        assert_eq!(measured.modified, Timestamp::try_from(newest).unwrap());
    }

    #[test]
    fn symlinks_are_not_counted_as_what_they_point_to() {
        let (_keep, root) = tree(&[
            ("target/real", "0123456789"),
            ("big/file", "0123456789012345678901234567890123456789"),
        ]);
        symlink(root.join("big"), root.join("target/link-to-big")).unwrap();
        symlink(root.join("big/file"), root.join("target/link-to-file")).unwrap();
        assert_eq!(
            FsItems.measure(&root.join("target")).unwrap().unwrap().size,
            Bytes::new(10)
        );
    }

    #[test]
    fn a_single_file_and_an_empty_directory_can_be_measured() {
        let (_keep, root) = tree(&[("file", "0123456789"), ("empty/", "")]);
        assert_eq!(
            FsItems.measure(&root.join("file")).unwrap().unwrap().size,
            Bytes::new(10)
        );
        assert_eq!(
            FsItems.measure(&root.join("empty")).unwrap().unwrap().size,
            Bytes::new(0)
        );
    }

    #[test]
    fn nothing_at_the_path_is_not_an_error() {
        let (_keep, root) = tree(&[("project/Cargo.toml", "")]);
        assert_eq!(FsItems.measure(&root.join("project/target")).unwrap(), None);
    }
}
