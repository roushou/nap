//! Errors about a config file, with the place they point at.

use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use miette::{LabeledSpan, NamedSource, SourceCode};

/// One problem with a config file.
///
/// Its `Display` is the message alone. It also implements
/// [`miette::Diagnostic`], which is how the CLI renders it with the offending
/// lines of the file underneath.
#[derive(Debug, Clone)]
pub struct ConfigDiagnostic {
    source: Arc<NamedSource<String>>,
    message: String,
    span: Option<Range<usize>>,
    label: Option<String>,
    related: Vec<(Range<usize>, String)>,
    help: Option<String>,
}

/// A position in a config file. Lines and columns start at 1; columns count
/// characters, not bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Location {
    /// Line number, starting at 1.
    pub line: usize,
    /// Column number, starting at 1.
    pub column: usize,
}

impl ConfigDiagnostic {
    pub(crate) fn new(
        source: Arc<NamedSource<String>>,
        message: impl Into<String>,
        span: Option<Range<usize>>,
    ) -> Self {
        Self {
            source,
            message: message.into(),
            span,
            label: None,
            related: Vec::new(),
            help: None,
        }
    }

    /// Adds text next to the underlined part of the file.
    #[must_use]
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// Adds a line of advice shown after the error.
    #[must_use]
    pub fn with_help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    pub(crate) fn with_related(mut self, span: Range<usize>, label: impl Into<String>) -> Self {
        self.related.push((span, label.into()));
        self
    }

    /// What is wrong.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The text shown next to the underlined part of the file, if any.
    pub fn label(&self) -> Option<&str> {
        self.label.as_deref()
    }

    /// The advice shown after the error, if any.
    pub fn help(&self) -> Option<&str> {
        self.help.as_deref()
    }

    /// The name of the config file, as it was given to the loader.
    pub fn file(&self) -> &str {
        self.source.name()
    }

    /// The byte range of the file the error points at, when there is one.
    pub fn span(&self) -> Option<Range<usize>> {
        self.span.clone()
    }

    /// The line and column the error points at, when there is one.
    pub fn location(&self) -> Option<Location> {
        let start = self.span.as_ref()?.start;
        let before = self.source.inner().get(..start)?;
        let line_start = before.rfind('\n').map_or(0, |newline| newline + 1);
        Some(Location {
            line: before.matches('\n').count() + 1,
            column: before.get(line_start..)?.chars().count() + 1,
        })
    }
}

impl fmt::Display for ConfigDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ConfigDiagnostic {}

impl miette::Diagnostic for ConfigDiagnostic {
    fn help<'a>(&'a self) -> Option<Box<dyn fmt::Display + 'a>> {
        self.help
            .as_ref()
            .map(|help| Box::new(help) as Box<dyn fmt::Display + 'a>)
    }

    fn source_code(&self) -> Option<&dyn SourceCode> {
        Some(self.source.as_ref())
    }

    fn labels(&self) -> Option<Box<dyn Iterator<Item = LabeledSpan> + '_>> {
        let primary = self
            .span
            .clone()
            .map(|span| LabeledSpan::new_primary_with_span(self.label.clone(), span));
        let related = self
            .related
            .iter()
            .map(|(span, label)| LabeledSpan::new_with_span(Some(label.clone()), span.clone()));
        Some(Box::new(primary.into_iter().chain(related)))
    }
}

/// Everything wrong with a config file: at least one [`ConfigDiagnostic`].
#[derive(Debug, Clone)]
pub struct ConfigErrors {
    file: String,
    diagnostics: Vec<ConfigDiagnostic>,
}

impl ConfigErrors {
    /// Groups the problems found in the file called `file`.
    pub fn new(file: impl Into<String>, diagnostics: Vec<ConfigDiagnostic>) -> Self {
        Self {
            file: file.into(),
            diagnostics,
        }
    }

    /// The name of the config file, as it was given to the loader.
    pub fn file(&self) -> &str {
        &self.file
    }

    /// The problems, in file order.
    pub fn diagnostics(&self) -> &[ConfigDiagnostic] {
        &self.diagnostics
    }
}

impl fmt::Display for ConfigErrors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.diagnostics.len();
        let noun = if count == 1 { "error" } else { "errors" };
        write!(f, "`{}` has {count} {noun}", self.file)
    }
}

impl std::error::Error for ConfigErrors {}

#[cfg(test)]
mod tests {
    use super::*;

    fn diagnostic(text: &str, span: Option<Range<usize>>) -> ConfigDiagnostic {
        let source = Arc::new(NamedSource::new("nap.toml", text.to_owned()));
        ConfigDiagnostic::new(source, "something is off", span)
    }

    #[test]
    fn location_counts_lines_and_characters_from_one() {
        let text = "a = 1\nnäme = \"x\"\n";
        let value = text.find("\"x\"").unwrap();
        assert_eq!(
            diagnostic(text, Some(0..1)).location(),
            Some(Location { line: 1, column: 1 })
        );
        assert_eq!(
            diagnostic(text, Some(value..value + 3)).location(),
            Some(Location { line: 2, column: 8 })
        );
        assert_eq!(diagnostic(text, None).location(), None);
    }

    #[test]
    fn display_is_the_message() {
        let diagnostic = diagnostic("", None)
            .with_help("try again")
            .with_label("here");
        assert_eq!(diagnostic.to_string(), "something is off");
        assert_eq!(diagnostic.file(), "nap.toml");
    }
}
