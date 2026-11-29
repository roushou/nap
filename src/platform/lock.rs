//! Making sure only one scheduler runs at a time.

use std::fs::{self, File};
use std::io;
use std::path::Path;

use rustix::fs::{FlockOperation, flock};

/// Proof that this process is the only one holding the lock on a file.
///
/// The lock is advisory and tied to the open file, so it is released when
/// this value is dropped or the process ends for any reason; a crash never
/// leaves a stale lock behind.
#[derive(Debug)]
pub struct InstanceLock {
    _file: File,
}

impl InstanceLock {
    /// Takes the lock on `path`, creating the file if needed. Returns `None`
    /// if another process already holds it.
    pub fn acquire(path: &Path) -> io::Result<Option<Self>> {
        if let Some(directory) = path.parent() {
            fs::create_dir_all(directory)?;
        }
        let file = File::options().create(true).append(true).open(path)?;
        match flock(&file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => Ok(Some(Self { _file: file })),
            Err(error) if error == rustix::io::Errno::WOULDBLOCK => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::{Duration, Instant};

    use tempfile::TempDir;

    use super::*;

    #[test]
    fn only_one_holder_at_a_time() {
        let directory = TempDir::new().unwrap();
        let path = directory.path().join("state/nap/daemon.lock");

        let first = InstanceLock::acquire(&path).unwrap();
        assert!(first.is_some());
        assert!(InstanceLock::acquire(&path).unwrap().is_none());

        drop(first);
        // Other tests in this process start child processes, and a child
        // briefly shares the lock between `fork` and `exec`; give any such
        // child a moment to let go.
        let give_up = Instant::now() + Duration::from_secs(5);
        while InstanceLock::acquire(&path).unwrap().is_none() {
            assert!(Instant::now() < give_up, "the lock was not released");
            thread::sleep(Duration::from_millis(10));
        }
    }
}
