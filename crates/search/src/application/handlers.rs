//! Resolves unique indexed definition locations for PHP route handlers in one batch.

use super::{ApplicationHit, HandlerLocation};
use crate::Deadline;
use rhumbly_core::SymbolKind;
use rhumbly_index::{IndexError, PublishedState, current_extractor_ids, read_workspace_store};
use rhumbly_store::{PhpDefinitionQuery, StoreError};
use std::{collections::BTreeSet, path::Path};

pub(super) fn resolve(
    repo: &Path,
    generation: i64,
    hits: &mut [ApplicationHit],
    deadline: Deadline,
) -> Option<&'static str> {
    const TIMEOUT_REASON: &str = "handler lookup deadline";
    let names: Vec<_> = hits
        .iter()
        .filter_map(|hit| hit.fact.handler.as_deref())
        .filter(|name| !name.is_empty() && *name != "closure")
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(str::to_owned)
        .collect();
    if names.is_empty() {
        return None;
    }
    if deadline.expired() {
        return Some(TIMEOUT_REASON);
    }
    let targets: Vec<_> = names.iter().map(|name| handler_target(name)).collect();
    let queries: Vec<_> = targets
        .iter()
        .map(|(kind, container, name)| PhpDefinitionQuery {
            kind: *kind,
            container: container.as_deref(),
            name,
        })
        .collect();
    let lookup = read_workspace_store(repo, |_, store| {
        store.unique_php_definitions(
            generation,
            &queries,
            &current_extractor_ids(),
            deadline.remaining(),
        )
    });
    if deadline.expired() || matches!(lookup, Err(IndexError::Store(StoreError::Interrupted))) {
        return Some(TIMEOUT_REASON);
    }
    let Ok(PublishedState::Available { snapshot, .. }) = lookup else {
        return None;
    };
    let mut locations = vec![None; names.len()];
    for definition in snapshot {
        locations[definition.query_index] = Some(HandlerLocation {
            path: definition.path,
            file_hash: definition.hash,
            byte_range: definition.range.start()..definition.range.end(),
        });
    }
    for hit in hits {
        if let Some(name) = hit.fact.handler.as_deref()
            && let Ok(index) = names.binary_search_by(|candidate| candidate.as_str().cmp(name))
        {
            hit.handler_location = locations[index].clone();
        }
    }
    None
}

fn handler_target(handler: &str) -> (SymbolKind, Option<String>, &str) {
    let handler = handler.trim_start_matches('\\');
    if let Some((class, method)) = handler.split_once("::") {
        (SymbolKind::Method, Some(class.replace('\\', ".")), method)
    } else if let Some((namespace, class)) = handler.rsplit_once('\\') {
        (SymbolKind::Class, Some(namespace.replace('\\', ".")), class)
    } else {
        (SymbolKind::Class, None, handler)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rhumbly_adapters::application::{AppLimits, adapters};
    use rhumbly_core::{ContentHash, RelativePath};
    use std::time::Duration;

    #[test]
    fn expired_handler_lookup_reports_incomplete_coverage() -> Result<(), Box<dyn std::error::Error>>
    {
        let path = "routes/web.php";
        let source = b"<?php Route::get('/users', 'Users@index');";
        let adapter = adapters()
            .iter()
            .find(|adapter| adapter.descriptor().id == "rhumbly.framework.php_web/1")
            .ok_or("missing PHP routes adapter")?;
        let fact = adapter
            .extract(path, source, AppLimits::default())
            .facts
            .pop()
            .ok_or("missing route fact")?;
        let mut hits = [ApplicationHit {
            path: RelativePath::new(path)?,
            revision: None,
            file_hash: ContentHash::new([0; 32]),
            line: 1,
            fact,
            handler_location: None,
            prefix_source: None,
        }];
        let reason = resolve(
            Path::new("."),
            1,
            &mut hits,
            Deadline::after(Duration::ZERO),
        );
        assert_eq!(reason, Some("handler lookup deadline"));
        assert!(hits[0].handler_location.is_none());
        Ok(())
    }
}
