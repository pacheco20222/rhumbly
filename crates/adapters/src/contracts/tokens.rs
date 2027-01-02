use super::{AdapterError, implementation};
use rhumbly_workspace::git::lf_line_endings;
use std::{borrow::Cow, ops::Range};
use tree_sitter::Node;

pub(super) fn initializer_owner(node: Node<'_>) -> bool {
    matches!(
        node.kind(),
        "static_item"
            | "var_spec"
            | "property_declaration"
            | "public_field_definition"
            | "field_definition"
    )
}

pub(super) fn skip_initializer<'tree>(
    children: &mut impl Iterator<Item = Node<'tree>>,
    initializers: &mut Vec<Range<usize>>,
) {
    if let Some(value) = children.find(|child| !child.is_extra()) {
        initializers.push(value.byte_range());
    }
}

pub(super) fn append_tokens(
    node: Node<'_>,
    source: &[u8],
    output: &mut Vec<u8>,
    depth: usize,
    crlf_checkout: bool,
    mut initializers: Option<&mut Vec<Range<usize>>>,
) -> Result<(), AdapterError> {
    let depth = depth.checked_sub(1).ok_or(AdapterError::ParseFailed)?;
    if node.is_extra() || matches!(node.kind(), "comment" | "line_comment" | "block_comment") {
        return Ok(());
    }
    if node.kind() == "accessor_list" || node.kind() == "accessor_declaration" {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if !implementation(node, child) && child.kind() != ";" {
                append_tokens(child, source, output, depth, crlf_checkout, None)?;
            }
        }
    } else if node.child_count() == 0 || node.kind().contains("string") {
        if let Some(bytes) = source.get(node.byte_range()) {
            let bytes = if crlf_checkout {
                lf_line_endings(bytes)
            } else {
                Cow::Borrowed(bytes)
            };
            output.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            output.extend_from_slice(&bytes);
        }
    } else {
        let mut cursor = node.walk();
        let mut children = node.children(&mut cursor);
        while let Some(child) = children.next() {
            if child.kind() == "="
                && matches!(node.kind(), "variable_declarator" | "property_element")
                && let Some(ranges) = initializers.as_deref_mut()
            {
                skip_initializer(&mut children, ranges);
            } else {
                append_tokens(
                    child,
                    source,
                    output,
                    depth,
                    crlf_checkout,
                    initializers.as_deref_mut(),
                )?;
            }
        }
    }
    Ok(())
}
