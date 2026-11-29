//! Rendering config errors for the terminal.

use miette::{GraphicalReportHandler, GraphicalTheme};

use crate::manifest::ConfigDiagnostic;

/// Renders each diagnostic with the lines of the config it points at,
/// followed by a blank line.
pub fn render(diagnostics: &[ConfigDiagnostic], color: bool) -> String {
    let theme = if color {
        GraphicalTheme::unicode()
    } else {
        GraphicalTheme::unicode_nocolor()
    };
    let handler = GraphicalReportHandler::new_themed(theme).with_links(false);

    let mut out = String::new();
    for diagnostic in diagnostics {
        if handler.render_report(&mut out, diagnostic).is_err() {
            // Rendering only fails if writing to the `String` does, which it
            // cannot; fall back to the bare message rather than lose it.
            out.push_str(&format!("{}: {diagnostic}\n", diagnostic.file()));
        }
        out.push('\n');
    }
    out
}
