//! Identify potential route targets of common directory-based include loops.

use super::{
    RoutingFile, argument, children, resolve_route_file_expression, route_file_root, text,
};
use tree_sitter::Node;

pub(super) fn route_glob_directory(
    include: Node<'_>,
    target: Node<'_>,
    file: &RoutingFile<'_>,
) -> Option<String> {
    if target.kind() != "variable_name" {
        return None;
    }
    let mut current = include;
    while let Some(parent) = current.parent() {
        if parent.kind() == "foreach_statement" {
            let mut parts = children(parent);
            let iterable = parts.next()?;
            let variable = parts.next()?;
            if text(variable, file.source) == text(target, file.source) {
                return glob_directory(iterable, file);
            }
        }
        current = parent;
    }
    None
}

fn glob_directory(iterable: Node<'_>, file: &RoutingFile<'_>) -> Option<String> {
    let function = iterable.child_by_field_name("function")?;
    if iterable.kind() != "function_call_expression"
        || !text(function, file.source)?
            .trim_start_matches('\\')
            .eq_ignore_ascii_case("glob")
    {
        return None;
    }
    let pattern = children(iterable.child_by_field_name("arguments")?).find_map(argument)?;
    let path = resolve_route_file_expression(pattern, file.path, file.source)?;
    route_file_root(&path)?;
    let directory = path.strip_suffix("/*.php")?;
    (!directory.contains(['*', '?', '[', '{'])).then(|| directory.to_owned())
}
