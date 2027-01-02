use super::{CountFields, LinkLabels, ResultFields, SiteFields, TargetFields};
use rhumbly_core::Certainty;
use rhumbly_search::calls::{CANDIDATE_SAMPLE, CallerLink};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Serialize)]
pub(super) struct CandidateGroupFields<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) site: Option<SiteFields<'a>>,
    pub(super) name: &'a str,
    pub(super) candidate_count: CountFields,
    pub(super) sample: Vec<TargetFields<'a>>,
}

pub(super) fn candidate_groups(
    links: &[CallerLink],
    all_candidates: bool,
) -> Vec<CandidateGroupFields<'_>> {
    if all_candidates {
        return Vec::new();
    }
    let mut sites = BTreeMap::<_, (bool, Vec<&CallerLink>)>::new();
    for link in links {
        let key = (
            &link.site.path,
            link.site.range.start(),
            link.site.range.end(),
        );
        let (resolved, candidates) = sites.entry(key).or_default();
        *resolved |= stronger(link.target.certainty);
        if link.target.resolution == "name_match" {
            candidates.push(link);
        }
    }
    sites
        .into_values()
        .filter_map(|(resolved, links)| {
            let first = links.first().filter(|_| !resolved)?;
            let targets: Vec<_> = links
                .iter()
                .flat_map(|link| std::iter::once(&link.target).chain(&link.other_targets))
                .collect();
            Some(CandidateGroupFields {
                site: Some(SiteFields::from(&first.site)),
                name: &first.site.name,
                candidate_count: CountFields {
                    count: targets.len(),
                    at_least: false,
                },
                sample: targets
                    .into_iter()
                    .take(CANDIDATE_SAMPLE)
                    .map(|target| TargetFields {
                        definition: ResultFields::from(&target.definition),
                        labels: LinkLabels::from(target),
                    })
                    .collect(),
            })
        })
        .collect()
}

pub(super) fn stronger(certainty: Certainty) -> bool {
    matches!(certainty, Certainty::VerifiedStatic | Certainty::Inferred)
}
