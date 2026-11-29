//! Where things are in the config file.
//!
//! The config types hold plain values, not spans. To still point at the
//! right place when a check fails after loading, the loader keeps this tree
//! of byte ranges alongside the config and looks positions up by key path.

use std::collections::BTreeMap;
use std::ops::Range;

use toml::Spanned;
use toml::de::{DeTable, DeValue};

/// The path to a key or value in the config, such as `rule[0].action.cwd`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyPath(Vec<Segment>);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    Key(String),
    Index(usize),
}

impl KeyPath {
    /// The path of the whole document.
    pub fn root() -> Self {
        Self::default()
    }

    /// The path of the `index`-th `[[rule]]` block, counting from zero.
    pub fn rule(index: usize) -> Self {
        Self::root().key("rule").index(index)
    }

    /// Extends the path with a table key.
    #[must_use]
    pub fn key(mut self, key: impl Into<String>) -> Self {
        self.0.push(Segment::Key(key.into()));
        self
    }

    /// Extends the path with an array index.
    #[must_use]
    pub fn index(mut self, index: usize) -> Self {
        self.0.push(Segment::Index(index));
        self
    }
}

/// Byte ranges of every table, array and value in a parsed config.
#[derive(Debug, Clone)]
pub(crate) struct SpanTree {
    root: Node,
}

#[derive(Debug, Clone)]
struct Node {
    span: Range<usize>,
    kind: Kind,
}

#[derive(Debug, Clone)]
enum Kind {
    Table(BTreeMap<String, Node>),
    Array(Vec<Node>),
    String(String),
    Other,
}

/// A `[[rule]]` block as found in the file, whether or not it is valid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RuleContext<'a> {
    /// Zero-based position of the block in the file.
    pub index: usize,
    /// The block's `name`, if it has one that is a string.
    pub name: Option<&'a str>,
    /// Where that name is.
    pub name_span: Option<&'a Range<usize>>,
}

impl SpanTree {
    pub(crate) fn new(document: &Spanned<DeTable<'_>>) -> Self {
        Self {
            root: Node::table(document.get_ref(), document.span()),
        }
    }

    /// The span of the value at `path`, or of its closest ancestor that
    /// exists, so a lookup always has somewhere to point.
    pub(crate) fn span(&self, path: &KeyPath) -> Range<usize> {
        let mut node = &self.root;
        for segment in &path.0 {
            let child = match (&node.kind, segment) {
                (Kind::Table(entries), Segment::Key(key)) => entries.get(key),
                (Kind::Array(items), Segment::Index(index)) => items.get(*index),
                _ => None,
            };
            match child {
                Some(child) => node = child,
                None => break,
            }
        }
        node.span.clone()
    }

    /// The `[[rule]]` block that the byte at `offset` belongs to.
    pub(crate) fn rule_at(&self, offset: usize) -> Option<RuleContext<'_>> {
        let Kind::Table(entries) = &self.root.kind else {
            return None;
        };
        let Kind::Array(rules) = &entries.get("rule")?.kind else {
            return None;
        };
        // A `[[rule]]` block's own span covers only its header, so find the
        // block by position: the last one that starts at or before `offset`.
        let index = rules.iter().rposition(|rule| rule.span.start <= offset)?;
        let name = match &rules.get(index)?.kind {
            Kind::Table(keys) => keys.get("name"),
            _ => None,
        };
        let name = name.and_then(|node| match &node.kind {
            Kind::String(text) => Some((text.as_str(), &node.span)),
            _ => None,
        });
        Some(RuleContext {
            index,
            name: name.map(|(text, _)| text),
            name_span: name.map(|(_, span)| span),
        })
    }
}

impl Node {
    fn table(table: &DeTable<'_>, span: Range<usize>) -> Self {
        let entries = table
            .iter()
            .map(|(key, value)| (key.get_ref().to_string(), Self::value(value)))
            .collect();
        Self {
            span,
            kind: Kind::Table(entries),
        }
    }

    fn value(value: &Spanned<DeValue<'_>>) -> Self {
        let span = value.span();
        match value.get_ref() {
            DeValue::Table(table) => Self::table(table, span),
            DeValue::Array(items) => Self {
                span,
                kind: Kind::Array(items.iter().map(Self::value).collect()),
            },
            DeValue::String(text) => Self {
                span,
                kind: Kind::String(text.to_string()),
            },
            _ => Self {
                span,
                kind: Kind::Other,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = r#"[[rule]]
name = "first"
trigger = "manual"
action = { exec = ["true", "--flag"], cwd = "~" }

[[rule]]
trigger = "login"
"#;

    fn tree() -> SpanTree {
        SpanTree::new(&DeTable::parse(TEXT).unwrap())
    }

    fn text_at(path: &KeyPath) -> &'static str {
        &TEXT[tree().span(path)]
    }

    #[test]
    fn finds_values_by_path() {
        assert_eq!(text_at(&KeyPath::rule(0).key("name")), "\"first\"");
        assert_eq!(text_at(&KeyPath::rule(0).key("action").key("cwd")), "\"~\"");
        assert_eq!(
            text_at(&KeyPath::rule(0).key("action").key("exec").index(1)),
            "\"--flag\""
        );
        assert_eq!(text_at(&KeyPath::rule(1).key("trigger")), "\"login\"");
    }

    #[test]
    fn falls_back_to_the_closest_ancestor() {
        let exec = KeyPath::rule(0).key("action").key("exec");
        assert_eq!(text_at(&exec.clone().index(9)), text_at(&exec));
        assert_eq!(
            text_at(&KeyPath::rule(1).key("action").key("cwd")),
            text_at(&KeyPath::rule(1))
        );
    }

    #[test]
    fn finds_the_rule_around_an_offset() {
        let tree = tree();
        let in_first = TEXT.find("--flag").unwrap();
        let first = tree.rule_at(in_first).unwrap();
        assert_eq!((first.index, first.name), (0, Some("first")));
        assert_eq!(
            first.name_span.map(|span| &TEXT[span.clone()]),
            Some("\"first\"")
        );

        let in_second = TEXT.find("login").unwrap();
        let second = tree.rule_at(in_second).unwrap();
        assert_eq!(
            (second.index, second.name, second.name_span),
            (1, None, None)
        );
    }
}
