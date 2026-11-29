//! Golden tests over the sample configs in `tests/fixtures/`.
//!
//! Every file under `invalid/` must fail to load, and the error exactly as a
//! user would see it is snapshotted. Every file under `valid/` must load, and
//! the resulting config is snapshotted.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fmt::Write;
use std::path::Path;

use miette::{GraphicalReportHandler, GraphicalTheme};

use super::diagnostic::ConfigErrors;
use super::load::load_str;

fn read(path: &Path) -> (String, String) {
    let name = path.file_name().unwrap().to_str().unwrap().to_owned();
    (name, std::fs::read_to_string(path).unwrap())
}

fn render(errors: &ConfigErrors) -> String {
    let handler =
        GraphicalReportHandler::new_themed(GraphicalTheme::unicode_nocolor()).with_links(false);
    let mut out = String::new();
    for diagnostic in errors.diagnostics() {
        assert!(
            diagnostic.location().is_some(),
            "config errors point into the file"
        );
        handler.render_report(&mut out, diagnostic).unwrap();
    }
    writeln!(out, "\n{errors}").unwrap();
    out
}

#[test]
fn invalid_configs_are_rejected_with_readable_errors() {
    insta::glob!("../../tests/fixtures/invalid", "*.toml", |path| {
        let (name, text) = read(path);
        let errors = match load_str(&name, text) {
            Ok(loaded) => panic!(
                "{name} should be rejected, but loaded as {:#?}",
                loaded.config()
            ),
            Err(errors) => errors,
        };
        insta::assert_snapshot!(render(&errors));
    });
}

#[test]
fn valid_configs_load() {
    insta::glob!("../../tests/fixtures/valid", "*.toml", |path| {
        let (name, text) = read(path);
        let loaded = match load_str(&name, text) {
            Ok(loaded) => loaded,
            Err(errors) => panic!("{name} should load, but failed:\n{}", render(&errors)),
        };
        insta::assert_debug_snapshot!(loaded.config());
    });
}

#[test]
fn valid_configs_round_trip() {
    insta::glob!("../../tests/fixtures/valid", "*.toml", |path| {
        let (name, text) = read(path);
        let config = load_str(&name, text).unwrap().into_config();
        let written = toml::to_string(&config).unwrap();
        let reloaded = load_str(&name, written.as_str()).unwrap().into_config();
        assert_eq!(
            reloaded, config,
            "{name} changed after a round trip through:\n{written}"
        );
    });
}

#[test]
fn schema_matches_the_types() {
    insta::assert_snapshot!(serde_json::to_string_pretty(&super::schema()).unwrap());
}
