//! Extracts the names that Rust `use` declarations bind, so a path or a call through them can be
//! tied to the module they come from, including renames (`use a::double as dbl`).

use super::{Collector, ExtractedImportNames, new_allowance, node_range, normalized_text};
use crate::calls::plain_scope::scan::{Allowance, range_of, walk};
use rhumbly_core::ExtractedImportName;
use std::time::{Duration, Instant};
use tree_sitter::Node;

pub(super) fn extract(
    root: Node<'_>,
    source: &[u8],
    started: Instant,
    timeout: Duration,
) -> ExtractedImportNames {
    let mut allowance = new_allowance(started, timeout);
    let mut collector = Collector::new(root);
    // `import_names_complete` is not used for Rust.
    collector.mark_incomplete();
    let _ = walk(
        root,
        |_| false,
        &mut allowance,
        |_path, node, allowance| {
            if node.kind() != "use_declaration" || node.has_error() {
                return Some(());
            }
            visit(node, source, allowance, &mut collector)
        },
    );
    collector.finish()
}

fn visit(
    declaration: Node<'_>,
    source: &[u8],
    allowance: &mut Allowance,
    collector: &mut Collector,
) -> Option<()> {
    let Some(argument) = declaration.child_by_field_name("argument") else {
        return Some(());
    };
    let mut pending = vec![(argument, String::new())];
    while let Some((part, prefix)) = pending.pop() {
        allowance.charge()?;
        match part.kind() {
            "use_as_clause" => {
                let path = part.child_by_field_name("path");
                let alias = part.child_by_field_name("alias");
                if let (Some(path), Some(alias)) = (path, alias)
                    && let Some(path) = normalized_text(source, path)
                {
                    let path = joined(&prefix, &path);
                    let local = normalized_text(source, alias);
                    bind(&path, local, alias, declaration, collector);
                }
            }
            "identifier" => {
                let local = normalized_text(source, part);
                let path = joined(&prefix, local.as_deref().unwrap_or_default());
                bind(&path, local, part, declaration, collector);
            }
            "scoped_identifier" => {
                if let (Some(name), Some(path)) = (
                    part.child_by_field_name("name"),
                    normalized_text(source, part),
                ) {
                    let local = normalized_text(source, name);
                    bind(&joined(&prefix, &path), local, name, declaration, collector);
                }
            }
            "use_list" => pending.extend(
                part.named_children(&mut part.walk())
                    .map(|child| (child, prefix.clone())),
            ),
            "use_wildcard" => glob(part, &prefix, source, collector),
            "scoped_use_list" => {
                let path = part
                    .child_by_field_name("path")
                    .and_then(|path| normalized_text(source, path));
                if let Some(list) = part.child_by_field_name("list") {
                    pending.push((list, joined(&prefix, path.as_deref().unwrap_or_default())));
                }
            }
            _ => {}
        }
    }
    Some(())
}

fn joined(prefix: &str, path: &str) -> String {
    match (prefix.is_empty(), path.is_empty()) {
        (true, _) => path.to_owned(),
        (false, true) => prefix.to_owned(),
        (false, false) => format!("{prefix}::{path}"),
    }
}

/// `path::*` binds no name here, but a module that has one may re-export any name.
fn glob(part: Node<'_>, prefix: &str, source: &[u8], collector: &mut Collector) {
    let (Some(text), Some(range)) = (normalized_text(source, part), node_range(part)) else {
        return;
    };
    let path = text.trim_end_matches('*').trim_end_matches("::");
    let module = joined(prefix, path);
    if module.is_empty() {
        return;
    }
    collector.push(
        ExtractedImportName {
            local: None,
            exported: Some("*".to_owned()),
            imported: "*".to_owned(),
            module: Some(module),
            range,
        },
        None,
    );
}

/// `node` is where lexical scoping finds the bound name.
fn bind(
    path: &str,
    local: Option<String>,
    node: Node<'_>,
    declaration: Node<'_>,
    collector: &mut Collector,
) {
    let (Some(local), Some(range)) = (local, node_range(node)) else {
        return;
    };
    // A name without a module, or the module itself, names no function.
    let Some((module, imported)) = path.rsplit_once("::") else {
        return;
    };
    if local == "_" || imported == "self" {
        return;
    }
    collector.push(
        ExtractedImportName {
            local: Some(local),
            exported: None,
            imported: imported.to_owned(),
            module: Some(module.to_owned()),
            range,
        },
        Some((range_of(node), declaration.start_byte())),
    );
}
