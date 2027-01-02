use super::{CallSite, cost, narrowing, semantic::refs::collect_scip_refs, state::State};
use rhumbly_core::{ByteRange, RelativePath};
use rhumbly_store::{CallDefinition, CallReference, DefinitionScan, StoreError, SymbolQuery};

mod aliases;
#[cfg(test)]
mod tests;
mod text;

struct ScannedCalls {
    sites: Vec<CallSite>,
    excluded: Vec<(RelativePath, ByteRange)>,
    incomplete: bool,
}

pub(super) fn run(
    state: &mut State<'_, '_>,
    name: &str,
    qualifier: Option<&str>,
) -> Result<Result<Vec<CallSite>, crate::SearchError>, StoreError> {
    let language = state.request.language;
    let mut definitions = definitions_for(state, name, language)?;
    let scanned = calls(state, name, qualifier, &definitions.definitions)?;
    if qualifier.is_none() {
        use rhumbly_core::Language::{JavaScript, TypeScript};
        let sibling = match language {
            Some(JavaScript) => Some(TypeScript),
            Some(TypeScript) => Some(JavaScript),
            _ => None,
        };
        if let Some(sibling) = sibling {
            let other = definitions_for(state, name, Some(sibling))?;
            definitions.cap_hit |= other.cap_hit;
            definitions.omitted_paths += other.omitted_paths;
            definitions.invalid += other.invalid;
            definitions.definitions.extend(other.definitions);
        }
    }
    if qualifier.is_none() && text::applies(state, &definitions, &scanned.sites) {
        state.note_lookup(
            definitions.cap_hit,
            "candidate_cap",
            definitions.omitted_paths,
            definitions.invalid,
        );
        if scanned.incomplete || definitions.cap_hit || definitions.omitted_paths > 0 {
            state.pack.uncounted = true;
        } else {
            match text::scan(state, name, &definitions, &scanned.sites, &scanned.excluded) {
                Ok(matches) => state.text_matches = matches,
                Err(error) => return Ok(Err(error)),
            }
        }
    }
    note_unknown(state, &scanned.sites, &definitions);
    Ok(Ok(scanned.sites))
}

fn definitions_for(
    state: &mut State<'_, '_>,
    name: &str,
    language: Option<rhumbly_core::Language>,
) -> Result<DefinitionScan, StoreError> {
    let query = SymbolQuery {
        name,
        ignore_case: state.request.ignore_case,
        kinds: &[],
    };
    let found = state
        .snapshot
        .definitions(&query, language, state.limits().candidate_cap + 1);
    Ok(state.guard(found)?.unwrap_or_default())
}

/// Keep the unknown-name notice when a complete lookup found neither calls nor a definition.
fn note_unknown(state: &mut State<'_, '_>, calls: &[CallSite], definitions: &DefinitionScan) {
    if calls.is_empty()
        && definitions.definitions.is_empty()
        && !definitions.cap_hit
        && definitions.invalid == 0
        && definitions.omitted_paths == 0
        && state.pack.reason.is_none()
        && state.reasons.is_empty()
        && !state.stopped()
    {
        state.unknown_names.push(state.request.query.clone());
    }
}

fn calls(
    state: &mut State<'_, '_>,
    name: &str,
    qualifier: Option<&str>,
    definitions: &[CallDefinition],
) -> Result<ScannedCalls, StoreError> {
    let cap = state.limits().candidate_cap;
    let found = state.snapshot.references(
        name,
        state.request.ignore_case,
        state.request.language,
        cap + 1,
    );
    let Some(mut scan) = state.guard(found)? else {
        return Ok(ScannedCalls {
            sites: Vec::new(),
            excluded: Vec::new(),
            incomplete: true,
        });
    };
    state.note_lookup(
        scan.cap_hit,
        "candidate_cap",
        scan.omitted_paths,
        scan.invalid,
    );
    scan.sites.truncate(cap);
    if qualifier.is_none() {
        aliases::append(state, name, &mut scan.sites, cap)?;
    }
    drop_unresolved_values(state, &mut scan.sites)?;
    let (scip_sites, upgraded_ts) =
        collect_scip_refs(state, name, qualifier, &scan.sites, cap, definitions)?;
    let incomplete = scan.cap_hit || scan.omitted_paths > 0 || scip_sites.len() >= cap;
    let mut excluded = Vec::with_capacity(scan.sites.len() + scip_sites.len());
    for site in &scip_sites {
        excluded.push((site.path.clone(), site.name_range));
    }
    for row in &scan.sites {
        excluded.push((row.path.clone(), row.reference.name_range));
    }
    let format = state.request.format;
    let minimum = cost::site_minimum(format);
    let mut compact = (format == crate::BudgetFormat::Compact)
        .then(|| cost::CompactRefsBudget::new(state.request.snippet));
    let mut results = Vec::new();
    for site in scip_sites {
        if state.full() {
            return Ok(ScannedCalls {
                sites: results,
                excluded,
                incomplete,
            });
        }
        let charge = compact
            .as_ref()
            .map_or_else(|| cost::site_cost(format, &site), |b| b.cost(&site));
        if state.pack.offer(charge) {
            if let Some(budget) = compact.as_mut() {
                budget.record(&site);
            }
            results.push(site);
        }
    }
    for row in &scan.sites {
        if upgraded_ts.contains(&(
            row.path.clone(),
            row.reference.range.start(),
            row.reference.range.end(),
        )) {
            continue;
        }
        if qualifier.is_some_and(|wanted| !state.qualifier_matches(row, wanted)) {
            continue;
        }
        if state.full() {
            break;
        }
        // Once the output is full, further rows are counted but not read.
        if state.pack.admit(minimum)
            && let Some((site, _)) = state.reference(row)
        {
            let charge = compact
                .as_ref()
                .map_or_else(|| cost::site_cost(format, &site), |b| b.cost(&site));
            if state.pack.offer(charge) {
                if let Some(budget) = compact.as_mut() {
                    budget.record(&site);
                }
                results.push(site);
            }
        }
    }
    Ok(ScannedCalls {
        sites: results,
        excluded,
        incomplete,
    })
}

/// Removes argument names that no evidence ties to a method, such as passed properties.
fn drop_unresolved_values(
    state: &mut State<'_, '_>,
    sites: &mut Vec<CallReference>,
) -> Result<(), StoreError> {
    let mut owners = narrowing::Owners::default();
    let mut cache = narrowing::TargetCache::default();
    let mut kept = Vec::with_capacity(sites.len());
    for row in sites.drain(..) {
        let reaches = narrowing::reaches_method(
            state,
            &mut owners,
            &mut cache,
            &row.reference,
            &row.path,
            row.language,
            row.enclosing.as_ref(),
        )?;
        if reaches == Some(true) {
            kept.push(row);
        }
    }
    *sites = kept;
    Ok(())
}
