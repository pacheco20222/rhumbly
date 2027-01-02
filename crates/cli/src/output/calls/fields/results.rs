use crate::output::{
    search::RangeFields,
    symbols::{ProvenanceFields, ResultFields},
};
use rhumbly_core::{ByteRange, Certainty, ReceiverKind, ReferenceKind, RelativePath, SymbolKind};
use rhumbly_search::calls::{
    CANDIDATE_SAMPLE, CallPath, CallResults, CallSite, Callee, CallerGroup, CallerLink,
    CandidateTarget, DefinitionCount,
};
use serde::Serialize;

mod groups;
use groups::{CandidateGroupFields, candidate_groups, stronger};

#[derive(Serialize)]
#[serde(untagged)]
pub(super) enum Results<'a> {
    Refs(Vec<SiteFields<'a>>),
    Callers(Vec<CallerFields<'a>>),
    Callees(Vec<CalleeFields<'a>>),
    Path(Vec<PathFields<'a>>),
}

impl<'a> Results<'a> {
    pub(super) fn new(results: &'a CallResults, all_candidates: bool) -> Self {
        match results {
            CallResults::Path(path) => {
                Self::Path(path.as_deref().into_iter().map(PathFields::from).collect())
            }
            CallResults::Refs(sites) => Self::Refs(sites.iter().map(SiteFields::from).collect()),
            CallResults::Callers(groups) => Self::Callers(
                groups
                    .iter()
                    .map(|group| CallerFields::new(group, all_candidates))
                    .collect(),
            ),
            CallResults::Callees(calls) => Self::Callees(
                calls
                    .iter()
                    .map(|callee| CalleeFields::new(callee, all_candidates))
                    .collect(),
            ),
        }
    }
}

#[derive(Serialize)]
pub(super) struct PathFields<'a> {
    start: ResultFields<'a>,
    steps: Vec<PathStepFields<'a>>,
}

#[derive(Serialize)]
struct PathStepFields<'a> {
    site: SiteFields<'a>,
    target: ResultFields<'a>,
    #[serde(flatten)]
    labels: LinkLabels<'a>,
}

impl<'a> From<&'a CallPath> for PathFields<'a> {
    fn from(path: &'a CallPath) -> Self {
        Self {
            start: ResultFields::from(&path.start),
            steps: path
                .steps
                .iter()
                .map(|step| PathStepFields {
                    site: SiteFields::from(&step.site),
                    target: ResultFields::from(&step.target.definition),
                    labels: LinkLabels::from(&step.target),
                })
                .collect(),
        }
    }
}

#[derive(Serialize)]
struct EnclosingFields<'a> {
    kind: SymbolKind,
    qualified_name: &'a str,
}

#[derive(Serialize)]
pub(super) struct SiteFields<'a> {
    kind: ReferenceKind,
    name: &'a str,
    path: &'a RelativePath,
    language: &'static str,
    line: u64,
    column: u64,
    byte_range: RangeFields,
    name_range: RangeFields,
    snippet: &'a str,
    receiver: ReceiverKind,
    receiver_type: Option<&'a str>,
    qualifier: Option<&'a str>,
    enclosing: Option<EnclosingFields<'a>>,
    provenance: ProvenanceFields<'a>,
}

impl<'a> From<&'a CallSite> for SiteFields<'a> {
    fn from(site: &'a CallSite) -> Self {
        let range = |range: ByteRange| RangeFields {
            start: range.start(),
            end: range.end(),
        };
        Self {
            kind: site.kind,
            name: &site.name,
            path: &site.path,
            language: site.language.as_str(),
            line: site.line,
            column: site.column,
            byte_range: range(site.range),
            name_range: range(site.name_range),
            snippet: &site.snippet,
            receiver: site.receiver,
            receiver_type: site.receiver_type.as_deref(),
            qualifier: site.qualifier.as_deref(),
            enclosing: site.enclosing.as_ref().map(|enclosing| EnclosingFields {
                kind: enclosing.kind,
                qualified_name: &enclosing.qualified_name,
            }),
            provenance: ProvenanceFields::from(&site.provenance),
        }
    }
}

#[derive(Serialize)]
struct CountFields {
    count: usize,
    at_least: bool,
}

impl From<DefinitionCount> for CountFields {
    fn from(count: DefinitionCount) -> Self {
        Self {
            count: count.count,
            at_least: count.at_least,
        }
    }
}

#[derive(Serialize)]
struct LinkLabels<'a> {
    certainty: Certainty,
    resolution: &'static str,
    resolver: &'a str,
}

impl<'a> From<&'a CandidateTarget> for LinkLabels<'a> {
    fn from(target: &'a CandidateTarget) -> Self {
        Self {
            certainty: target.certainty,
            resolution: target.resolution,
            resolver: target.resolver.as_ref(),
        }
    }
}

#[derive(Serialize)]
pub(super) struct CallerFields<'a> {
    caller: Option<ResultFields<'a>>,
    links: Vec<LinkFields<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    candidate_groups: Vec<CandidateGroupFields<'a>>,
}

impl<'a> CallerFields<'a> {
    fn new(group: &'a CallerGroup, all_candidates: bool) -> Self {
        Self {
            caller: group.caller.as_ref().map(ResultFields::from),
            links: group
                .links
                .iter()
                .filter(|link| all_candidates || link.target.resolution != "name_match")
                .map(LinkFields::from)
                .collect(),
            candidate_groups: candidate_groups(&group.links, all_candidates),
        }
    }
}

#[derive(Serialize)]
struct LinkFields<'a> {
    site: SiteFields<'a>,
    target: ResultFields<'a>,
    #[serde(flatten)]
    labels: LinkLabels<'a>,
    /// Further overloads that the same call may reach.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    other_targets: Vec<TargetFields<'a>>,
    ambiguity: CountFields,
    depth: usize,
}

impl<'a> From<&'a CallerLink> for LinkFields<'a> {
    fn from(link: &'a CallerLink) -> Self {
        Self {
            site: SiteFields::from(&link.site),
            target: ResultFields::from(&link.target.definition),
            labels: LinkLabels::from(&link.target),
            other_targets: link
                .other_targets
                .iter()
                .map(|target| TargetFields {
                    definition: ResultFields::from(&target.definition),
                    labels: LinkLabels::from(target),
                })
                .collect(),
            ambiguity: CountFields::from(link.ambiguity),
            depth: link.depth,
        }
    }
}

#[derive(Serialize)]
struct TargetFields<'a> {
    definition: ResultFields<'a>,
    #[serde(flatten)]
    labels: LinkLabels<'a>,
}

#[derive(Serialize)]
pub(super) struct CalleeFields<'a> {
    definition: ResultFields<'a>,
    site: SiteFields<'a>,
    targets: Vec<TargetFields<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    candidate_group: Option<CandidateGroupFields<'a>>,
    total: CountFields,
    unresolved: bool,
    targets_excluded_stale: usize,
    targets_excluded_narrowing: usize,
    certainty: Certainty,
}

impl<'a> CalleeFields<'a> {
    fn new(callee: &'a Callee, all_candidates: bool) -> Self {
        let has_direct_target = callee
            .targets
            .iter()
            .any(|target| stronger(target.certainty));
        let candidates = callee
            .targets
            .iter()
            .filter(|target| target.resolution == "name_match")
            .collect::<Vec<_>>();
        Self {
            definition: ResultFields::from(&callee.definition),
            site: SiteFields::from(&callee.site),
            targets: callee
                .targets
                .iter()
                .filter(|target| all_candidates || target.resolution != "name_match")
                .map(|target| TargetFields {
                    definition: ResultFields::from(&target.definition),
                    labels: LinkLabels::from(target),
                })
                .collect(),
            candidate_group: (!all_candidates && !has_direct_target && !candidates.is_empty())
                .then(|| CandidateGroupFields {
                    name: &callee.site.name,
                    site: None,
                    candidate_count: CountFields::from(callee.total),
                    sample: candidates
                        .into_iter()
                        .take(CANDIDATE_SAMPLE)
                        .map(|target| TargetFields {
                            definition: ResultFields::from(&target.definition),
                            labels: LinkLabels::from(target),
                        })
                        .collect(),
                }),
            total: CountFields::from(callee.total),
            unresolved: callee.unresolved,
            targets_excluded_stale: callee.targets_excluded_stale,
            targets_excluded_narrowing: callee.targets_excluded_narrowing,
            certainty: callee.certainty,
        }
    }
}
