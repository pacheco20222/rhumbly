//! Reads the C# files that declare or call route builder methods, whatever the request's scope,
//! so a route shows the same URL with and without a filter.

use super::{ApplicationRequest, MAX_SCAN_FILES, scan::MAX_SCAN_BYTES};
use crate::{Deadline, read_verified};
use rhumbly_adapters::application::{
    AppCategory, AppFact, adapters,
    php_routes::{PhpRouteLinks, PhpRouteOutcome},
    routes::{PrefixSource, RouteLinks, RouteOutcome},
};
use rhumbly_core::{ContentHash, RelativePath};
use rhumbly_index::{PublishedState, read_published_matching_files};
use rhumbly_store::FileRecord;
use serde::Serialize;
use std::{
    collections::HashMap,
    ops::Range,
    path::Path,
    time::{Duration, Instant},
};

const MAX_PASS_TIME: Duration = Duration::from_secs(60);

/// The call in another place that supplied a route's group prefix.
#[derive(Clone, Debug, Serialize)]
pub struct PrefixEvidence {
    pub path: RelativePath,
    #[serde(serialize_with = "super::serialize_hash")]
    pub file_hash: ContentHash,
    pub byte_range: Range<u64>,
}

pub(super) struct RouteScan<'a> {
    files: Vec<&'a FileRecord>,
    indices: HashMap<&'a RelativePath, usize>,
    links: RouteLinks,
    php_files: Vec<&'a FileRecord>,
    php_links: PhpRouteLinks,
    limit: Instant,
    /// Why some file was not read, with an example when one is known.
    gap: Option<(&'static str, Option<RelativePath>)>,
    php_gap: Option<(&'static str, Option<RelativePath>)>,
}

/// The files that may supply a group prefix.
pub(super) struct RouteSources {
    /// None when the request already covers every file.
    pub(super) files: Option<Vec<FileRecord>>,
    /// Why the list is not complete.
    pub(super) cut: Option<&'static str>,
}

/// None when the request cannot return an ASP.NET route.
pub(super) fn route_files(
    request: &ApplicationRequest,
    deadline: Deadline,
    generation: i64,
    files: &[FileRecord],
    capped: bool,
) -> Option<RouteSources> {
    if !wanted(request, files) {
        return None;
    }
    if request.path_prefix.is_none() && !capped {
        return Some(RouteSources {
            files: None,
            cut: None,
        });
    }
    let limit = MAX_SCAN_FILES as usize;
    let published = read_published_matching_files(
        &request.repo,
        deadline.remaining(),
        limit + 1,
        is_route_source,
        None,
    );
    Some(match published {
        Ok(PublishedState::Available {
            snapshot: ((current, sources), _),
            ..
        }) if current.id == generation => RouteSources {
            cut: (sources.len() > limit).then_some("lookup cap"),
            files: Some(sources),
        },
        Ok(_) => RouteSources {
            files: Some(Vec::new()),
            cut: Some("index changed"),
        },
        Err(_) => RouteSources {
            files: Some(Vec::new()),
            cut: Some("deadline"),
        },
    })
}

/// Whether the request can return an ASP.NET or PHP route from a file it covers.
fn wanted(request: &ApplicationRequest, files: &[FileRecord]) -> bool {
    let route = AppCategory::Route.as_str();
    request
        .category
        .as_deref()
        .is_none_or(|category| category == route)
        && files.iter().any(|file| {
            is_route_source(file.path.as_str())
                && adapters().iter().any(|adapter| {
                    adapter.supports(file.path.as_str())
                        && request
                            .adapter
                            .as_deref()
                            .is_none_or(|id| id == adapter.descriptor().id)
                })
        })
}

fn is_csharp(path: &str) -> bool {
    path.ends_with(".cs")
}

fn is_php(path: &str) -> bool {
    path.ends_with(".php") && !path.ends_with(".blade.php")
}

fn is_route_source(path: &str) -> bool {
    is_csharp(path) || is_php(path)
}

impl<'a> RouteScan<'a> {
    /// `cut` says why the file list itself is not complete. The pass may use half of the time
    /// that is left, so the facts in scope are still read on a large repository.
    pub(super) fn read(
        root: &Path,
        files_all: &'a [FileRecord],
        cut: Option<&'static str>,
        deadline: Deadline,
    ) -> Self {
        let files: Vec<_> = files_all
            .iter()
            .filter(|file| is_csharp(file.path.as_str()))
            .collect();
        let limit = Instant::now() + (deadline.remaining() / 2).min(MAX_PASS_TIME);
        let mut bytes = 0_u64;
        let mut failure = None;
        let (mut links, unread) = RouteLinks::read(files.len(), limit, |index, buffer| {
            let file = files[index];
            // Each pass over the files starts again at the first one.
            bytes = if index == 0 { 0 } else { bytes };
            bytes = bytes.saturating_add(file.size);
            failure = if bytes > MAX_SCAN_BYTES {
                Some("extraction limit")
            } else {
                match file.content_hash {
                    None => Some("unreadable or oversized file"),
                    Some(hash) => (!read_verified(root, file, &hash, buffer)).then_some("stale"),
                }
            };
            failure.is_none()
        });
        let reason = failure.unwrap_or_else(|| limit_reason(limit));
        if cut.is_some() {
            links.mark_incomplete();
        }
        let php_files: Vec<_> = files_all
            .iter()
            .filter(|file| is_php(file.path.as_str()))
            .collect();
        let php_paths: Vec<&str> = php_files.iter().map(|file| file.path.as_str()).collect();
        let mut php_bytes = 0_u64;
        let mut php_failure = None;
        let (mut php_links, php_unread) =
            PhpRouteLinks::read(&php_paths, limit, |index, buffer| {
                let file = php_files[index];
                php_bytes = php_bytes.saturating_add(file.size);
                php_failure = if php_bytes > MAX_SCAN_BYTES {
                    Some("extraction limit")
                } else {
                    match file.content_hash {
                        None => Some("unreadable or oversized file"),
                        Some(hash) => {
                            (!read_verified(root, file, &hash, buffer)).then_some("stale")
                        }
                    }
                };
                php_failure.is_none()
            });
        let php_reason = php_failure.unwrap_or_else(|| limit_reason(limit));
        if cut.is_some() {
            php_links.mark_incomplete();
        }
        Self {
            indices: files
                .iter()
                .enumerate()
                .map(|(index, file)| (&file.path, index))
                .collect(),
            links,
            php_links,
            limit,
            gap: unread
                .map(|index| (reason, Some(files[index].path.clone())))
                .or_else(|| cut.map(|reason| (reason, None))),
            php_gap: php_unread
                .map(|index| (php_reason, Some(php_files[index].path.clone())))
                .or_else(|| cut.map(|reason| (reason, None))),
            files,
            php_files,
        }
    }

    /// Settles a route and returns the evidence for its prefix, or the gap that hides it.
    pub(super) fn settle(&mut self, path: &RelativePath, fact: &mut AppFact) -> Settled {
        match self.php_links.settle(fact) {
            PhpRouteOutcome::Drop => return Settled::Drop,
            PhpRouteOutcome::Joined(source) => {
                return Settled::Done(source.and_then(|source| self.php_evidence(&source)));
            }
            PhpRouteOutcome::Incomplete => return Settled::Hidden,
            PhpRouteOutcome::Limited => return Settled::Limited,
            PhpRouteOutcome::Unresolved => return Settled::Done(None),
            PhpRouteOutcome::Unchanged => {}
        }
        // A file that is missing from an incomplete list still loses its one-file answer.
        let index = self.indices.get(path).copied().unwrap_or(usize::MAX);
        match self.links.settle(index, fact) {
            RouteOutcome::Joined(source) => {
                Settled::Done(source.and_then(|source| self.evidence(&source)))
            }
            RouteOutcome::Incomplete => Settled::Hidden,
            RouteOutcome::Unchanged | RouteOutcome::Unresolved => Settled::Done(None),
        }
    }

    pub(super) fn gap(&self) -> (&'static str, Option<&RelativePath>) {
        self.gap
            .as_ref()
            .or(self.php_gap.as_ref())
            .map_or((limit_reason(self.limit), None), |(reason, path)| {
                (*reason, path.as_ref())
            })
    }

    fn evidence(&self, source: &PrefixSource) -> Option<PrefixEvidence> {
        let file = self.files.get(source.file)?;
        Some(PrefixEvidence {
            path: file.path.clone(),
            file_hash: file.content_hash?,
            byte_range: source.span.start as u64..source.span.end as u64,
        })
    }

    fn php_evidence(&self, source: &PrefixSource) -> Option<PrefixEvidence> {
        let file = self.php_files.get(source.file)?;
        Some(PrefixEvidence {
            path: file.path.clone(),
            file_hash: file.content_hash?,
            byte_range: source.span.start as u64..source.span.end as u64,
        })
    }
}

/// Why callers are not known in full although every file was read.
fn limit_reason(limit: Instant) -> &'static str {
    if Instant::now() >= limit {
        "deadline"
    } else {
        "extraction limit"
    }
}

pub(super) enum Settled {
    Done(Option<PrefixEvidence>),
    /// A file that could not be read may hold the call that supplies the prefix.
    Hidden,
    /// Candidate fact was invalidated by cross-file resolution.
    Drop,
    Limited,
}
