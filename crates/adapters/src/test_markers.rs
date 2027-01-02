mod health;

use super::{AdapterError, ExtractLimits, parse};
use rhumbly_core::{ByteRange, Language};
use std::time::{Duration, Instant};
use tree_sitter::{Node, Tree};

/// A parsed source file for inspecting source-local test attributes.
pub struct TestMarkers<'a> {
    source: &'a [u8],
    language: Language,
    tree: Tree,
}

impl<'a> TestMarkers<'a> {
    pub fn parse(
        language: Language,
        source: &'a [u8],
        limits: &ExtractLimits,
    ) -> Result<Self, AdapterError> {
        if source.len() > limits.max_input_bytes {
            return Err(AdapterError::InputTooLarge);
        }
        Ok(Self {
            source,
            language,
            tree: parse(language, source, Instant::now(), limits.timeout)?,
        })
    }

    /// Checks the declaration corresponding to the complete verified definition range.
    pub fn has(&self, range: ByteRange) -> bool {
        let (Ok(start), Ok(end)) = (usize::try_from(range.start()), usize::try_from(range.end()))
        else {
            return false;
        };
        let Some(node) = self
            .tree
            .root_node()
            .named_descendant_for_byte_range(start, end)
        else {
            return false;
        };
        if node.start_byte() != start || node.end_byte() != end {
            return false;
        }
        self.marked_node(node)
    }

    /// Whether a bounded scan found any marker in this parsed file.
    pub fn any(&self, timeout: Duration) -> Option<bool> {
        let root = self.tree.root_node();
        let mut cursor = root.walk();
        let started = Instant::now();
        for _ in 0..100_000 {
            if started.elapsed() >= timeout {
                return None;
            }
            if self.marked_node(cursor.node()) {
                return Some(true);
            }
            if cursor.goto_first_child() {
                continue;
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return (!root.has_error()).then_some(false);
                }
            }
        }
        None
    }

    /// Finds plainly named JavaScript and TypeScript test registrations.
    pub fn script_cases(&self, timeout: Duration) -> (Vec<(ByteRange, String)>, bool) {
        if !matches!(self.language, Language::TypeScript | Language::JavaScript) {
            return (Vec::new(), true);
        }
        crate::test_markers_script::cases(self.source, self.tree.root_node(), timeout)
    }

    fn marked_node(&self, node: Node<'_>) -> bool {
        match self.language {
            Language::Rust if node.kind() == "function_item" => self.rust(node),
            Language::CSharp
                if matches!(
                    node.kind(),
                    "method_declaration" | "local_function_statement"
                ) =>
            {
                self.attributes(
                    node,
                    "attribute_list",
                    &["Fact", "Theory", "Test", "TestMethod", "TestCase"],
                )
            }
            Language::Php
                if matches!(node.kind(), "method_declaration" | "function_definition") =>
            {
                self.php(node)
            }
            Language::TypeScript | Language::JavaScript
                if matches!(
                    node.kind(),
                    "function_declaration"
                        | "generator_function_declaration"
                        | "method_definition"
                        | "class_declaration"
                        | "variable_declarator"
                        | "call_expression"
                ) =>
            {
                crate::test_markers_script::javascript(self.source, node)
            }
            Language::Go => crate::test_markers_go::has(self.source, node),
            Language::Python => crate::test_markers_script::python(self.source, node),
            _ => false,
        }
    }

    fn rust(&self, node: Node<'_>) -> bool {
        let mut preceding = node.prev_named_sibling();
        for _ in 0..128 {
            let Some(sibling) = preceding else {
                break;
            };
            match sibling.kind() {
                "attribute_item" => {
                    if let Some(attribute) = sibling.named_child(0)
                        && let Some(name) = attribute.named_child(0)
                        && matches!(name.kind(), "identifier" | "scoped_identifier")
                        && last_segment(self.text(name)) == "test"
                    {
                        return true;
                    }
                }
                "line_comment" | "block_comment" => {}
                _ => break,
            }
            preceding = sibling.prev_named_sibling();
        }
        false
    }

    fn php(&self, node: Node<'_>) -> bool {
        self.attributes(node, "attribute_list", &["Test"])
            || node.prev_named_sibling().is_some_and(|sibling| {
                sibling.kind() == "comment"
                    && self.text(sibling).starts_with("/**")
                    && self
                        .text(sibling)
                        .split(|character: char| character.is_whitespace() || character == '*')
                        .any(|word| word == "@test")
            })
            || node.kind() == "method_declaration"
                && node
                    .child_by_field_name("name")
                    .is_some_and(|name| self.text(name).starts_with("test"))
                && node
                    .parent()
                    .and_then(|body| body.parent())
                    .is_some_and(|class| {
                        class.kind() == "class_declaration" && self.php_test_case(class)
                    })
    }

    fn php_test_case(&self, class: Node<'_>) -> bool {
        let mut cursor = class.walk();
        class.named_children(&mut cursor).any(|child| {
            child.kind() == "base_clause"
                && child
                    .named_child(0)
                    .is_some_and(|base| last_segment(self.text(base)).ends_with("TestCase"))
        })
    }

    fn attributes(&self, node: Node<'_>, list: &str, markers: &[&str]) -> bool {
        let mut cursor = node.walk();
        node.named_children(&mut cursor)
            .take_while(|child| child.kind() == list)
            .any(|group| self.attribute_group(group, markers))
    }

    fn attribute_group(&self, node: Node<'_>, markers: &[&str]) -> bool {
        let mut cursor = node.walk();
        node.named_children(&mut cursor)
            .any(|child| match child.kind() {
                "attribute_group" => self.attribute_group(child, markers),
                "attribute" => child.named_child(0).is_some_and(|name| {
                    let name = last_segment(self.text(name));
                    markers.contains(&name)
                        || name
                            .strip_suffix("Attribute")
                            .is_some_and(|name| markers.contains(&name))
                }),
                _ => false,
            })
    }

    fn text(&self, node: Node<'_>) -> &'a str {
        node.utf8_text(self.source).unwrap_or_default()
    }
}

fn last_segment(name: &str) -> &str {
    name.rsplit([':', '.', '\\']).next().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]
    use super::*;
    use crate::extractor_for;

    fn marked(language: Language, source: &str) -> Vec<String> {
        let source = source.as_bytes();
        let limits = ExtractLimits::default();
        let parsed = TestMarkers::parse(language, source, &limits).expect("parse");
        extractor_for(language)
            .extract(source, &limits)
            .expect("extract")
            .symbols
            .into_iter()
            .filter(|symbol| parsed.has(symbol.range))
            .map(|symbol| symbol.name)
            .collect()
    }

    #[test]
    fn rust_test_attribute_variants() {
        for marker in ["test", "tokio::test", "custom::test"] {
            let source = format!("#[{marker}]\nfn check() {{}}\nfn helper() {{}}\n");
            assert_eq!(marked(Language::Rust, &source), ["check"], "{marker}");
        }
        assert!(marked(Language::Rust, "#[cfg(test)]\nfn helper() {}").is_empty());
    }

    #[test]
    fn csharp_test_attribute_variants() {
        for marker in [
            "Fact",
            "Theory",
            "Test",
            "TestMethod",
            "TestCase",
            "Xunit.FactAttribute",
        ] {
            let source =
                format!("class Suite {{ [{marker}] public void Check() {{}} void Helper() {{}} }}");
            assert_eq!(marked(Language::CSharp, &source), ["Check"], "{marker}");
        }
    }

    #[test]
    fn php_test_case_method_and_test_annotation_variants() {
        let source = "<?php
            class Suite extends \\Project\\BaseTestCase {
                public function testPrefix() {}
                public function helper() {}
            }
            class Other {
                /** @test */
                public function documented() {}
                #[\\PHPUnit\\Framework\\Attributes\\Test]
                public function attributed() {}
                public function testWithoutBase() {}
            }";
        assert_eq!(
            marked(Language::Php, source),
            ["testPrefix", "documented", "attributed"]
        );
    }
}
