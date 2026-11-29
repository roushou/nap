//! `nap`: rule-based personal automation for macOS and Linux.
//!
//! The modules form layers, each using only the ones listed before it:
//!
//! - [`manifest`]: the types of `nap.toml`, the loader and the JSON Schema.
//!   No I/O beyond reading the file.
//! - [`engine`]: running rules, conditions, items, the scheduling planner and
//!   run history, written against traits for everything that touches the
//!   system.
//! - [`platform`]: the macOS and Linux implementations of those traits.
//! - [`env`](mod@env): what Nap reads from the process environment.
//! - [`files`]: where Nap's own files are.
//! - [`cli`]: the command line: arguments, subcommands and what they print.

mod cli;
mod engine;
mod env;
mod files;
mod manifest;
mod platform;

use std::process::ExitCode;

use cli::Cli;
use env::Env;

fn main() -> ExitCode {
    let env = Env::from_process();
    Cli::parse().run(&env)
}

#[cfg(test)]
mod layering {
    //! The layers are modules of one crate, so the compiler does not stop one
    //! from reaching into a later one. These tests do.

    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::fs;
    use std::path::{Path, PathBuf};

    /// Every top-level module, in layer order.
    const LAYERS: [&str; 6] = ["manifest", "engine", "platform", "env", "files", "cli"];

    fn sources(module: &str) -> Vec<PathBuf> {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let file = src.join(format!("{module}.rs"));
        if file.exists() {
            return vec![file];
        }
        let mut files = Vec::new();
        let mut dirs = vec![src.join(module)];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    files.push(path);
                }
            }
        }
        files
    }

    fn assert_uses_only(module: &str, allowed: &[&str]) {
        let files = sources(module);
        assert!(!files.is_empty(), "no sources found for `{module}`");
        for file in files {
            let text = fs::read_to_string(&file).unwrap();
            for layer in LAYERS {
                if layer == module || allowed.contains(&layer) {
                    continue;
                }
                let path = format!("crate::{layer}");
                assert!(
                    !text.contains(&path),
                    "{} uses `{path}`, but `{module}` may use only {allowed:?}",
                    file.display(),
                );
            }
        }
    }

    #[test]
    fn manifest_uses_no_other_module() {
        assert_uses_only("manifest", &[]);
    }

    #[test]
    fn engine_uses_only_the_manifest() {
        assert_uses_only("engine", &["manifest"]);
    }

    #[test]
    fn platform_implements_the_engine() {
        assert_uses_only("platform", &["manifest", "engine"]);
    }

    #[test]
    fn env_uses_no_other_module() {
        assert_uses_only("env", &[]);
    }

    #[test]
    fn files_uses_only_the_env() {
        assert_uses_only("files", &["env"]);
    }

    #[test]
    fn output_only_formats() {
        // Inside `cli`: what is printed must not depend on how a subcommand
        // runs, nor on the platform.
        for file in sources("cli/output") {
            let text = fs::read_to_string(&file).unwrap();
            for path in ["commands", "crate::platform", "crate::env", "crate::files"] {
                assert!(
                    !text.contains(path),
                    "{} names `{path}`, but `cli::output` only formats",
                    file.display(),
                );
            }
        }
    }
}
