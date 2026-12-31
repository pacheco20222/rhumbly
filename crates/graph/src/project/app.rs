mod bindings;
mod infra;
mod routes;

pub(super) use routes::RouteFiles;

use super::nodes::{SymbolEntry, file_node_id, route_node_id, service_node_id};
use crate::{
    Edge, EdgeKind, Evidence, GraphBuilder, GraphError, GraphLimits, Node, NodeId, NodeKind,
};
use rhumbly_adapters::{
    TestMarkers,
    application::{self as app, AppCategory, AppLimits},
};
use rhumbly_core::{ContentHash, language_for_path};
use rhumbly_store::FileRecord;
use std::collections::BTreeSet;

#[allow(clippy::too_many_arguments)]
pub(super) fn collect_app_facts(
    file: &FileRecord,
    hash: ContentHash,
    bytes: &[u8],
    file_symbols: &[&SymbolEntry],
    limits: GraphLimits,
    routes: &mut RouteFiles<'_>,
    builder: &mut GraphBuilder,
    edges: &mut Vec<Edge>,
) -> Result<(), GraphError> {
    let path_str = file.path.as_str();
    let file_id = file_node_id(&file.path)?;
    for adapter in app::adapters() {
        if !adapter.supports(path_str) || adapter.descriptor().id == app::LARAVEL_ADAPTER_ID {
            continue;
        }
        let extraction = adapter.extract(path_str, bytes, AppLimits::default());
        for mut fact in extraction.facts {
            if builder.nodes_truncated() {
                break;
            }
            if !routes.settle(&file.path, &mut fact) {
                continue;
            }
            match fact.category {
                AppCategory::Route => {
                    add_route(
                        file,
                        hash,
                        file_symbols,
                        &file_id,
                        limits,
                        builder,
                        edges,
                        fact,
                    )?;
                }
                AppCategory::DiRegistration | AppCategory::Middleware => {
                    bindings::add(file, hash, limits, builder, &fact)?;
                }
                AppCategory::Service => {
                    let svc_id = service_node_id(&file.path, &fact.name)?;
                    builder.try_add_node(Node {
                        id: svc_id,
                        kind: NodeKind::Service,
                        name: fact.name.clone(),
                        qualified_name: Some(fact.name.clone()),
                        language: None,
                        path: Some(file.path.clone()),
                        file_hash: Some(hash),
                        byte_range: Some(fact.byte_range),
                        extractor: Some(fact.adapter_id.to_owned()),
                        certainty: fact.certainty,
                        attributes: std::collections::BTreeMap::new(),
                    })?;
                }
                AppCategory::Dependency if fact.adapter_id == "rhumbly.infra.docker/1" => {
                    add_service_dep(file, hash, builder, edges, &fact)?;
                }
                AppCategory::ContainerImage
                | AppCategory::Port
                | AppCategory::CiJob
                | AppCategory::CiTrigger
                | AppCategory::CiAction => {
                    infra::add_fact(file, hash, &file_id, limits, builder, edges, &fact)?;
                }
                AppCategory::Dependency
                | AppCategory::BladeComponent
                | AppCategory::EloquentAttribute
                | AppCategory::EloquentCast
                | AppCategory::EloquentModel
                | AppCategory::EloquentRelation
                | AppCategory::EloquentScope
                | AppCategory::View
                | AppCategory::ViewParameter
                | AppCategory::ViewReference => {}
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn add_route(
    file: &FileRecord,
    hash: ContentHash,
    file_symbols: &[&SymbolEntry],
    file_id: &NodeId,
    limits: GraphLimits,
    builder: &mut GraphBuilder,
    edges: &mut Vec<Edge>,
    fact: app::AppFact,
) -> Result<(), GraphError> {
    let mut attributes = std::collections::BTreeMap::new();
    if limits.max_attributes_per_node > 0
        && let Some(method) = &fact.target
    {
        attributes.insert(String::from("method"), method.clone());
    }
    if attributes.len() < limits.max_attributes_per_node
        && let Some(handler) = &fact.handler
    {
        attributes.insert(String::from("handler"), handler.clone());
    }
    let qualified = fact.target.as_ref().map_or_else(
        || fact.name.clone(),
        |method| format!("{method} {}", fact.name),
    );
    // Flask decorators and Laravel match/resource calls can emit multiple routes at one range.
    let identity = if matches!(
        fact.adapter_id,
        "rhumbly.framework.python_web/1" | "rhumbly.framework.php_web/1"
    ) {
        &qualified
    } else {
        &fact.name
    };
    let route_id = route_node_id(&file.path, fact.byte_range, identity)?;
    let added = builder.try_add_node(Node {
        id: route_id.clone(),
        kind: NodeKind::Route,
        name: fact.name.clone(),
        qualified_name: Some(qualified),
        language: language_for_path(&file.path),
        path: Some(file.path.clone()),
        file_hash: Some(hash),
        byte_range: Some(fact.byte_range),
        extractor: Some(fact.adapter_id.to_owned()),
        certainty: fact.certainty,
        attributes,
    })?;
    if !added {
        return Ok(());
    }
    let source_id =
        enclosing_symbol(file_symbols, fact.byte_range, builder).unwrap_or_else(|| file_id.clone());
    if builder.contains_node(&source_id) && edges.len() <= limits.max_edges {
        edges.push(Edge {
            source: source_id,
            target: route_id,
            kind: EdgeKind::ExposesRoute,
            certainty: fact.certainty,
            evidence: vec![Evidence {
                path: file.path.clone(),
                file_hash: hash,
                byte_range: fact.byte_range,
                extractor: fact.adapter_id.to_owned(),
                certainty: fact.certainty,
            }],
            build_context: None,
        });
    }
    Ok(())
}

fn add_service_dep(
    file: &FileRecord,
    hash: ContentHash,
    builder: &mut GraphBuilder,
    edges: &mut Vec<Edge>,
    fact: &app::AppFact,
) -> Result<(), GraphError> {
    let Some(target_name) = &fact.target else {
        return Ok(());
    };
    let source_id = service_node_id(&file.path, &fact.name)?;
    let target_id = service_node_id(&file.path, target_name)?;
    if builder.contains_node(&source_id)
        && builder.try_add_node(Node {
            id: target_id.clone(),
            kind: NodeKind::Service,
            name: target_name.clone(),
            qualified_name: Some(target_name.clone()),
            language: None,
            path: Some(file.path.clone()),
            file_hash: Some(hash),
            byte_range: Some(fact.byte_range),
            extractor: Some(fact.adapter_id.to_owned()),
            certainty: fact.certainty,
            attributes: std::collections::BTreeMap::new(),
        })?
    {
        edges.push(Edge {
            source: source_id,
            target: target_id,
            kind: EdgeKind::DependsOn,
            certainty: fact.certainty,
            evidence: vec![Evidence {
                path: file.path.clone(),
                file_hash: hash,
                byte_range: fact.byte_range,
                extractor: fact.adapter_id.to_owned(),
                certainty: fact.certainty,
            }],
            build_context: None,
        });
    }
    Ok(())
}

pub(super) fn collect_test_markers(
    markers: &TestMarkers<'_>,
    file_symbols: &[&SymbolEntry],
    limits: GraphLimits,
    builder: &mut GraphBuilder,
    test_symbols: &mut BTreeSet<NodeId>,
) {
    for sym in file_symbols {
        let Some(range) = sym.range else {
            continue;
        };
        if markers.has(range) && builder.contains_node(&sym.id) {
            test_symbols.insert(sym.id.clone());
            if let Some(node) = builder.node_mut(&sym.id)
                && node.attributes.len() < limits.max_attributes_per_node
            {
                node.attributes
                    .insert(String::from("test"), String::from("true"));
            }
        }
    }
}

fn enclosing_symbol(
    file_symbols: &[&SymbolEntry],
    span: rhumbly_core::ByteRange,
    builder: &GraphBuilder,
) -> Option<NodeId> {
    file_symbols
        .iter()
        .filter_map(|sym| {
            let range = sym.range?;
            let contains = range.start() <= span.start() && span.end() <= range.end();
            (contains && builder.contains_node(&sym.id)).then_some((
                range.len(),
                sym.ordinal,
                sym.id.clone(),
            ))
        })
        .min_by_key(|(len, ordinal, _)| (*len, *ordinal))
        .map(|(_, _, id)| id)
}
