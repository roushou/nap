//! Helpers shared by the platform tests.

use std::fs;
use std::path::Path;
use std::process::Command;

/// Writes an executable `sh` script at `path`.
///
/// The test process never opens `path` for writing. On Linux, a test thread
/// that forks while another holds an executable open for writing hands that
/// file to its child until the child calls `exec`, and running the file then
/// fails with "Text file busy". So the script is written under another name
/// and `install` copies it into place from a separate process.
pub(super) fn write_script(path: &Path, body: &str) {
    let mut source = path.as_os_str().to_owned();
    source.push(".source");
    fs::write(&source, format!("#!/bin/sh\n{body}\n")).unwrap();
    let status = Command::new("install")
        .args(["-m", "755"])
        .arg(&source)
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success(), "install {} failed", path.display());
}
