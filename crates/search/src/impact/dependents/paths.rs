use super::{Edges, Node, Root, select};
use crate::{
    deadline::Deadline,
    impact::{
        Definition, Dependent, Evidence, ImpactError, ImpactPath, ImpactReport, ImpactRequest,
        Link, markers::MarkerCache,
    },
    symbols::SymbolHit,
};
use rhumbly_core::{Certainty, ContentHash, RelativePath};
use rhumbly_store::FileRecord;
use rhumbly_workspace::Workspace;
use std::collections::BTreeMap;

pub(super) fn collect(
    workspace: &Workspace,
    files: &[FileRecord],
    request: &ImpactRequest,
    deadline: Deadline,
    edges: &Edges<'_>,
    roots: Vec<Root>,
    output: &mut ImpactReport,
) -> Result<bool, ImpactError> {
    let mut paths = Paths {
        edges,
        request,
        deadline,
        results: BTreeMap::new(),
        used: 0,
        truncated: false,
        candidate: false,
    };
    paths.expand_roots(&roots)?;
    paths.finish(workspace, files, output)
}

struct Paths<'a> {
    edges: &'a Edges<'a>,
    request: &'a ImpactRequest,
    deadline: Deadline,
    results: BTreeMap<(RelativePath, u64, u64), (Dependent, Option<&'a SymbolHit>)>,
    used: usize,
    truncated: bool,
    candidate: bool,
}

impl<'a> Paths<'a> {
    fn expand_roots(&mut self, roots: &[Root]) -> Result<(), ImpactError> {
        // Enumerate all paths at a depth before spending budget on deeper ones.
        for depth in 1..=self.request.depth {
            for root in roots {
                if self.truncated || self.deadline.expired() {
                    return Ok(());
                }
                let key = node_from_definition(&root.fact);
                self.expand(root, &mut vec![key], &mut Vec::new(), depth)?;
            }
        }
        Ok(())
    }

    fn expand(
        &mut self,
        root: &Root,
        visited: &mut Vec<Node>,
        links: &mut Vec<Link>,
        depth: usize,
    ) -> Result<(), ImpactError> {
        let Some(reached) = visited.last().cloned() else {
            return Ok(());
        };
        let Some(edges) = self.edges.get(&reached) else {
            return Ok(());
        };
        for &(caller, edge) in edges {
            if self.deadline.expired() || self.truncated {
                break;
            }
            let target = links
                .last()
                .and_then(|link| link.caller.as_ref())
                .unwrap_or(&root.fact);
            let site = &edge.site;
            // With overloads, report the evidence for the definition this edge was reached by.
            let matched = edge
                .other_targets
                .iter()
                .find(|other| node(&other.definition) == reached)
                .unwrap_or(&edge.target);
            let link = Link {
                path: site.path.clone(),
                name: site.name.clone(),
                caller: caller.map(definition),
                target: target.clone(),
                site: Evidence::new(
                    "worktree",
                    site.provenance.file_hash,
                    site.range,
                    &site.provenance.extractor,
                ),
                certainty: matched.certainty,
                resolver: matched.resolver.clone(),
            };
            links.push(link);
            if links.len() == depth {
                self.admit(root, caller, links)?;
            } else if let Some(caller) = caller {
                let next = node(caller);
                if !visited.contains(&next) {
                    visited.push(next);
                    self.expand(root, visited, links, depth)?;
                    visited.pop();
                }
            }
            links.pop();
        }
        Ok(())
    }

    fn admit(
        &mut self,
        root: &Root,
        caller: Option<&'a SymbolHit>,
        links: &[Link],
    ) -> Result<(), ImpactError> {
        let Some(last) = links.last() else {
            return Ok(());
        };
        let certainty = links
            .iter()
            .map(|link| link.certainty)
            .min_by_key(|&certainty| strength(certainty))
            .unwrap_or(Certainty::Unresolved);
        self.candidate |= certainty == Certainty::Candidate;
        let path = ImpactPath {
            changed_symbol: root.cause.clone(),
            links: links.to_vec(),
            certainty,
        };
        self.used += serde_json::to_vec(&path)?.len();
        if self.used > crate::impact::MAX_EVIDENCE_BYTES {
            self.truncated = true;
            return Ok(());
        }
        self.group(last, caller, path);
        Ok(())
    }

    fn group(&mut self, last: &Link, caller: Option<&'a SymbolHit>, path: ImpactPath) {
        let evidence = last
            .caller
            .as_ref()
            .map_or(&last.site, |fact| &fact.provenance);
        let key = (
            last.path.clone(),
            evidence.byte_range.start,
            evidence.byte_range.end,
        );
        let (dependent, _) = self.results.entry(key).or_insert_with(|| {
            (
                Dependent {
                    key: 0,
                    path: last.path.clone(),
                    name: caller.map_or(&last.name, |hit| &hit.name).clone(),
                    provenance: evidence.clone(),
                    certainty: path.certainty,
                    impact_paths: Vec::new(),
                },
                caller,
            )
        });
        if strength(path.certainty) > strength(dependent.certainty) {
            dependent.certainty = path.certainty;
        }
        dependent.impact_paths.push(path);
    }

    fn finish(
        self,
        workspace: &Workspace,
        files: &[FileRecord],
        output: &mut ImpactReport,
    ) -> Result<bool, ImpactError> {
        if self.truncated {
            output.truncate("impact_path_cap");
        }
        if self.candidate {
            output.note("candidate_links");
        }
        let mut ranked: Vec<_> = self.results.into_values().collect();
        ranked.sort_by(|(a, _), (b, _)| rank(a).cmp(&rank(b)));
        let markers = MarkerCache::new(&workspace.root, files, self.deadline);
        Ok(select::add_ranked(
            ranked,
            markers,
            self.deadline,
            self.request.limit,
            output,
        ))
    }
}

fn rank(dependent: &Dependent) -> (usize, std::cmp::Reverse<u8>, &RelativePath, u64, u64) {
    (
        dependent
            .impact_paths
            .first()
            .map_or(usize::MAX, |path| path.links.len()),
        std::cmp::Reverse(strength(dependent.certainty)),
        &dependent.path,
        dependent.provenance.byte_range.start,
        dependent.provenance.byte_range.end,
    )
}

fn strength(certainty: Certainty) -> u8 {
    match certainty {
        Certainty::Unresolved => 0,
        Certainty::Candidate => 1,
        Certainty::Inferred => 2,
        Certainty::Explicit => 3,
        Certainty::VerifiedStatic => 4,
    }
}

pub(super) fn node(hit: &SymbolHit) -> Node {
    key(
        &hit.path,
        hit.provenance.file_hash,
        hit.byte_range.start(),
        hit.byte_range.end(),
    )
}

pub(super) fn node_from_definition(fact: &Definition) -> Node {
    let range = fact.provenance.byte_range;
    (
        fact.path.clone(),
        fact.provenance.file_hash.clone(),
        range.start,
        range.end,
    )
}

fn key(path: &RelativePath, hash: ContentHash, start: u64, end: u64) -> Node {
    (path.clone(), hash.to_string(), start, end)
}

fn definition(hit: &SymbolHit) -> Definition {
    Definition {
        path: hit.path.clone(),
        name: hit.name.clone(),
        qualified_name: hit.qualified_name.clone(),
        symbol_kind: hit.kind,
        language: hit.language.as_str(),
        provenance: Evidence::new(
            "worktree",
            hit.provenance.file_hash,
            hit.byte_range,
            &hit.provenance.extractor,
        ),
    }
}
