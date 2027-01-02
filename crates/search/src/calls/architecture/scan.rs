use super::{
    Anchor, ArchitectureReport, ArchitectureRequest, Evidence, PATH_CAP,
    graph::{GRAPH_CAP, Graph},
};
use crate::{
    BudgetFormat, DEFAULT_BUDGET_BYTES,
    calls::{
        CallLimits, CallQuery, CallRequest, CallSite, CandidateTarget,
        narrowing::{Owners, Site, TargetCache, narrow, renamed},
        source::Grounder,
        state::State,
    },
    deadline::Deadline,
};
use rhumbly_core::{Certainty, Freshness, Language, RelativePath};
use rhumbly_store::{CallReference, CallSnapshot, StoreError};
use rhumbly_workspace::Workspace;
use std::collections::BTreeSet;

const SITE_CAP: usize = 20_000;
const FILE_SITE_CAP: usize = 512;
const TARGET_CAP: usize = 64;

pub(super) fn collect(
    workspace: &Workspace,
    snapshot: &CallSnapshot<'_>,
    request: &ArchitectureRequest,
    deadline: Deadline,
    report: &mut ArchitectureReport,
) -> Result<(), StoreError> {
    let call = CallRequest {
        query: String::new(),
        operation: CallQuery::Callees,
        language: None,
        ignore_case: false,
        limit: request.limit,
        budget_bytes: DEFAULT_BUDGET_BYTES,
        format: BudgetFormat::Json,
        all_candidates: true,
        snippet: false,
        strict: request.strict,
        timeout: deadline.remaining(),
        limits: CallLimits {
            count_cap: TARGET_CAP,
            ..CallLimits::default()
        },
    };
    let ground = Grounder::new(
        &workspace.root,
        &snapshot.files,
        snapshot.generation.revision.as_ref(),
    );
    let mut scan = Scan {
        state: State::new(&call, snapshot, ground, deadline),
        targets: TargetCache::default(),
        owners: Owners::default(),
        graph: modules(snapshot, request.limit, deadline, report),
    };
    scan.files(report)?;
    for reason in &scan.state.reasons {
        report.truncation.note(reason);
    }
    if scan.state.ground.files.skipped.stale_files > 0 {
        report.freshness = Freshness::Stale;
    } else if scan.state.ground.files.skipped.invalid_index_entries > 0 {
        report.truncation.note("invalid_index_entries");
        if report.freshness == Freshness::Fresh {
            report.freshness = Freshness::Partial;
        }
    }
    let summarize = !scan.state.stopped();
    if !summarize {
        report.truncation.note("query_timeout");
    }
    scan.graph.finish(report, summarize);
    Ok(())
}

fn module(path: &RelativePath) -> &str {
    path.as_str()
        .rsplit_once('/')
        .map_or(".", |(parent, _)| parent)
}

fn modules<'a>(
    snapshot: &'a CallSnapshot<'_>,
    limit: usize,
    deadline: Deadline,
    report: &mut ArchitectureReport,
) -> Graph<'a> {
    let truncation = &mut report.truncation;
    let mut graph = Graph::default();
    let mut all = BTreeSet::new();
    for file in &snapshot.files {
        if deadline.expired() {
            truncation.note("query_timeout");
            break;
        }
        let path = module(&file.path);
        if file.path.as_str().len() > PATH_CAP {
            truncation.note("path_cap");
            continue;
        }
        all.insert(path);
        *graph.modules.entry(path).or_default() += 1;
        if Language::for_path(&file.path).is_some() {
            *graph.code.entry(path).or_default() += 1;
        }
        if graph.modules.len() > limit.min(GRAPH_CAP) {
            graph.modules.pop_last();
            truncation.graph_limit(limit, "node_cap");
        }
    }
    report.coverage.modules = all.len();
    graph
}

struct Scan<'a, 'db> {
    state: State<'a, 'db>,
    targets: TargetCache,
    owners: Owners,
    graph: Graph<'a>,
}

impl Scan<'_, '_> {
    fn files(&mut self, report: &mut ArchitectureReport) -> Result<(), StoreError> {
        let limit = self.state.request.limit;
        for file in &self.state.snapshot.files {
            if self.state.stopped() || self.state.reasons.contains("lookup_memory_cap") {
                break;
            }
            if file.path.as_str().len() > PATH_CAP
                || !self.graph.modules.contains_key(module(&file.path))
            {
                continue;
            }
            let remaining = SITE_CAP - report.coverage.examined_call_sites;
            if remaining == 0 {
                report.truncation.note("call_site_cap");
                break;
            }
            let cap = remaining.min(FILE_SITE_CAP);
            let scan = self.state.snapshot.file_calls(file, cap + 1);
            let Some(mut scan) = self.state.guard(scan)? else {
                break;
            };
            report.coverage.examined_call_sites += scan.examined.min(cap);
            self.state.ground.files.skipped.invalid_index_entries += scan.invalid;
            if scan.cap_hit {
                report.truncation.note(if remaining <= FILE_SITE_CAP {
                    "call_site_cap"
                } else {
                    "file_call_site_cap"
                });
                scan.sites.truncate(cap);
            }
            for row in scan.sites {
                if self.state.stopped() || self.state.reasons.contains("lookup_memory_cap") {
                    break;
                }
                self.site(&row, report, limit)?;
            }
        }
        Ok(())
    }

    fn site(
        &mut self,
        row: &CallReference,
        report: &mut ArchitectureReport,
        limit: usize,
    ) -> Result<(), StoreError> {
        let Some((site, Some(_))) = self.state.reference(row) else {
            return Ok(());
        };
        let call = Site::from(row);
        let through = renamed(&mut self.state, &mut self.owners, &mut self.targets, &call)?;
        let (scan, policy) = match through {
            Some(through) => through,
            None => {
                let Some(scan) = self
                    .targets
                    .rows(&mut self.state, &site.name, row.language)?
                else {
                    return Ok(());
                };
                let policy = narrow(
                    &mut self.state,
                    &mut self.owners,
                    &row.reference,
                    &row.path,
                    row.language,
                    row.enclosing.as_ref(),
                    Some(&scan),
                )?;
                (scan, policy)
            }
        };
        let Some((&source, _)) = self.graph.modules.get_key_value(module(&site.path)) else {
            return Ok(());
        };
        for definition in scan
            .definitions
            .iter()
            .filter(|target| policy.allows(target))
        {
            if self.state.stopped() {
                break;
            }
            let path = &definition.symbol.path;
            let Some((&target, _)) = self.graph.modules.get_key_value(module(path)) else {
                continue;
            };
            if source == target || path.as_str().len() > PATH_CAP {
                continue;
            }
            let Some(hit) = self.state.ground.definition(definition) else {
                continue;
            };
            let link = policy.target(hit);
            if !matches!(link.certainty, Certainty::Candidate | Certainty::Inferred) {
                continue;
            }
            if !self
                .graph
                .add_edge((source, target), limit, link.certainty, || {
                    evidence(&site, link)
                })
            {
                report.truncation.graph_limit(limit, "edge_cap");
            }
        }
        Ok(())
    }
}

fn evidence(site: &CallSite, link: CandidateTarget) -> Evidence {
    Evidence {
        certainty: link.certainty,
        resolver: link.resolver,
        call_site: Anchor {
            path: site.path.clone(),
            byte_range: site.range.into(),
            file_hash: site.provenance.file_hash.to_string(),
            extractor: site.provenance.extractor.clone(),
        },
        target: Anchor {
            path: link.definition.path,
            byte_range: link.definition.byte_range.into(),
            file_hash: link.definition.provenance.file_hash.to_string(),
            extractor: link.definition.provenance.extractor,
        },
    }
}
