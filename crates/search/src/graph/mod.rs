//! Bounded Cypher traversal over the shared graph projection.

mod pipeline;
mod report;

pub(crate) use pipeline::run;

use crate::query::{QueryRequest, Stage};
use rhumbly_core::Language;

const ROW_CAP: usize = 100_000;
const FILE_CAP: usize = 10_000;

// Only narrow coverage when every node explicitly selects the same language.
fn scope(request: &QueryRequest) -> Vec<Language> {
    let mut languages = request
        .pattern
        .stages
        .iter()
        .filter_map(|stage| match stage {
            Stage::Match { patterns, .. } => Some(patterns),
            Stage::With { .. } => None,
        })
        .flatten()
        .flat_map(|chain| {
            std::iter::once(&chain.first).chain(chain.hops.iter().map(|(_, node)| node))
        })
        .map(|node| node.language);
    match languages.next() {
        Some(Some(language)) if languages.all(|filter| filter == Some(language)) => vec![language],
        _ => Language::ALL.to_vec(),
    }
}

// Only these labels have a complete node inventory without workspace enrichment.
fn node_only(request: &QueryRequest) -> bool {
    request.pattern.stages.iter().all(|stage| match stage {
        Stage::With { .. } => true,
        Stage::Match { patterns, .. } => patterns.iter().all(|chain| {
            chain.hops.is_empty()
                && matches!(
                    chain.first.label,
                    Some(rhumbly_graph::NodeKind::File | rhumbly_graph::NodeKind::Symbol)
                )
        }),
    })
}

// Queries restricted to symbol nodes and code relationships exclude non-source files.
fn structural_only(request: &QueryRequest) -> bool {
    request.pattern.stages.iter().all(|stage| match stage {
        Stage::With { .. } => true,
        Stage::Match { patterns, .. } => patterns.iter().all(|chain| {
            std::iter::once(&chain.first)
                .chain(chain.hops.iter().map(|(_, node)| node))
                .all(|node| node.label == Some(rhumbly_graph::NodeKind::Symbol))
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DEFAULT_BUDGET_BYTES, DEFAULT_LIMIT, DEFAULT_TIMEOUT, query::Pattern};

    #[test]
    fn scope_checks_language_filters_in_every_match_chain() -> Result<(), crate::query::ParseError>
    {
        for (query, expected) in [
            (
                "MATCH (a {language:'rust'}), (b {language:'rust'}) MATCH (c {language:'rust'}) RETURN a.name",
                vec![Language::Rust],
            ),
            (
                "MATCH (a {language:'rust'}), (b) RETURN a.name",
                Language::ALL.to_vec(),
            ),
            (
                "MATCH (a {language:'rust'}) MATCH (b {language:'php'}) RETURN a.name",
                Language::ALL.to_vec(),
            ),
        ] {
            let request = QueryRequest {
                pattern: Pattern::parse(query)?,
                revision: None,
                limit: DEFAULT_LIMIT,
                budget_bytes: DEFAULT_BUDGET_BYTES,
                timeout: DEFAULT_TIMEOUT,
                strict: false,
            };
            assert_eq!(scope(&request), expected, "{query}");
        }
        Ok(())
    }
}
