use super::{ArchitectureReport, Dependency, Evidence, Hub, Module, Truncation};
use rhumbly_core::Certainty;
use std::collections::BTreeMap;

pub(super) const GRAPH_CAP: usize = 256;

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct Graph<'a> {
    pub(super) modules: BTreeMap<&'a str, usize>,
    /// Source files of each module that has any.
    pub(super) code: BTreeMap<&'a str, usize>,
    edges: BTreeMap<(&'a str, &'a str), Counts>,
}

#[derive(Default)]
struct Counts {
    inferred: usize,
    candidate: usize,
    evidence: Vec<Evidence>,
}

impl<'a> Graph<'a> {
    pub(super) fn add_edge(
        &mut self,
        pair: (&'a str, &'a str),
        limit: usize,
        certainty: Certainty,
        evidence: impl FnOnce() -> Evidence,
    ) -> bool {
        let full = self.edges.len() == limit.min(GRAPH_CAP);
        let counts = match self.edges.entry(pair) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(_) if full => return false,
            std::collections::btree_map::Entry::Vacant(entry) => entry.insert(Counts::default()),
        };
        let count = match certainty {
            Certainty::Inferred => &mut counts.inferred,
            Certainty::Candidate => &mut counts.candidate,
            _ => return true,
        };
        if *count == 0 {
            counts.evidence.push(evidence());
        }
        *count += 1;
        true
    }

    pub(super) fn finish(self, report: &mut ArchitectureReport, summarize: bool) {
        let indices: BTreeMap<_, _> = self
            .modules
            .keys()
            .enumerate()
            .map(|(index, &path)| (path, index))
            .collect();
        let mut outgoing = vec![Vec::new(); indices.len()];
        let mut incoming = outgoing.clone();
        for ((source, target), counts) in self.edges {
            let (from, to) = (indices[source], indices[target]);
            outgoing[from].push(to);
            incoming[to].push(from);
            report.edges.push(Dependency {
                source: source.to_owned(),
                target: target.to_owned(),
                evidence_count: counts.inferred + counts.candidate,
                inferred: counts.inferred,
                candidate: counts.candidate,
                evidence: counts.evidence,
            });
        }
        let names: Vec<_> = self.modules.keys().copied().collect();
        if summarize {
            report.cycles = cycles(&outgoing, &incoming)
                .into_iter()
                .map(|group| {
                    group
                        .into_iter()
                        .map(|node| names[node].to_owned())
                        .collect()
                })
                .collect();
            report.entrypoints = incoming
                .iter()
                .zip(&names)
                .filter(|(edges, _)| edges.is_empty())
                .map(|(_, &path)| path.to_owned())
                .collect();
            report.fan_in = hubs(&incoming, &names);
            report.fan_out = hubs(&outgoing, &names);
        }
        report.modules = self
            .modules
            .into_iter()
            .map(|(path, files)| Module {
                path: path.to_owned(),
                files,
                code_files: self.code.get(path).copied().unwrap_or(0),
            })
            .collect();
    }
}

impl Truncation {
    pub(super) fn graph_limit(&mut self, limit: usize, cap: &'static str) {
        self.note(if limit <= GRAPH_CAP { "limit" } else { cap });
    }
}

fn hubs(adjacency: &[Vec<usize>], names: &[&str]) -> Vec<Hub> {
    let mut hubs: Vec<_> = adjacency
        .iter()
        .zip(names)
        .filter(|(edges, _)| !edges.is_empty())
        .map(|(edges, &path)| Hub {
            path: path.to_owned(),
            degree: edges.len(),
        })
        .collect();
    hubs.sort_by(|a, b| b.degree.cmp(&a.degree).then_with(|| a.path.cmp(&b.path)));
    hubs
}

// Kosaraju's algorithm with explicit stacks. Adjacency indices come from the bounded graph.
fn cycles(outgoing: &[Vec<usize>], incoming: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let mut seen = vec![false; outgoing.len()];
    let mut order = Vec::new();
    for node in 0..outgoing.len() {
        if !seen[node] {
            postorder(node, outgoing, &mut seen, &mut order);
        }
    }
    seen.fill(false);
    let mut cycles = Vec::new();
    for node in order.into_iter().rev() {
        if !seen[node] {
            let mut group = Vec::new();
            postorder(node, incoming, &mut seen, &mut group);
            if group.len() > 1 {
                group.sort_unstable();
                cycles.push(group);
            }
        }
    }
    cycles.sort_unstable();
    cycles
}

fn postorder(node: usize, adjacency: &[Vec<usize>], seen: &mut [bool], order: &mut Vec<usize>) {
    seen[node] = true;
    let mut stack = vec![(node, adjacency[node].iter())];
    while let Some((node, children)) = stack.last_mut() {
        match children.next() {
            Some(&child) if !seen[child] => {
                seen[child] = true;
                stack.push((child, adjacency[child].iter()));
            }
            Some(_) => {}
            None => {
                order.push(*node);
                stack.pop();
            }
        }
    }
}
