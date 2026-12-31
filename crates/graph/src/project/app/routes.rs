use crate::project::{dependencies::DependencyTrees, workspace::read_verified};
use rhumbly_adapters::application::{
    AppFact,
    php_routes::{PhpRouteLinks, PhpRouteOutcome},
    routes::RouteLinks,
};
use rhumbly_core::RelativePath;
use rhumbly_store::FileRecord;
use std::{
    collections::BTreeMap,
    path::Path,
    time::{Duration, Instant},
};

const MAX_PASS_TIME: Duration = Duration::from_secs(10);

/// ASP.NET and PHP route groups/prefixes joined over all files of the generation.
pub(in crate::project) struct RouteFiles<'a> {
    indices: BTreeMap<&'a RelativePath, usize>,
    links: RouteLinks,
    php_links: PhpRouteLinks,
    /// The pass ran out of time, so another build may resolve more routes.
    pub(in crate::project) timed_out: bool,
}

impl<'a> RouteFiles<'a> {
    /// A file that cannot be read leaves the routes that depend on callers unresolved.
    pub(in crate::project) fn read(
        root: &Path,
        files_all: &'a [FileRecord],
        dependencies: &DependencyTrees,
    ) -> Self {
        let files: Vec<_> = files_all
            .iter()
            .filter(|file| file.path.as_str().ends_with(".cs") && dependencies.includes(&file.path))
            .collect();
        let deadline = Instant::now() + MAX_PASS_TIME;
        let (links, unread) = RouteLinks::read(files.len(), deadline, |index, buffer| {
            let file = files[index];
            file.content_hash
                .is_some_and(|hash| read_verified(root, file, &hash, buffer))
        });
        let php_files: Vec<_> = files_all
            .iter()
            .filter(|file| {
                let path = file.path.as_str();
                path.ends_with(".php")
                    && !path.ends_with(".blade.php")
                    && dependencies.includes(&file.path)
            })
            .collect();
        let php_paths: Vec<&str> = php_files.iter().map(|file| file.path.as_str()).collect();
        let (php_links, php_unread) = PhpRouteLinks::read(&php_paths, deadline, |index, buffer| {
            let file = php_files[index];
            file.content_hash
                .is_some_and(|hash| read_verified(root, file, &hash, buffer))
        });
        Self {
            indices: files
                .iter()
                .enumerate()
                .map(|(index, file)| (&file.path, index))
                .collect(),
            links,
            php_links,
            timed_out: (unread.is_some() || php_unread.is_some()) && Instant::now() >= deadline,
        }
    }

    /// Returns `false` when a candidate fact is invalidated by cross-file resolution.
    pub(super) fn settle(&mut self, path: &RelativePath, fact: &mut AppFact) -> bool {
        if matches!(self.php_links.settle(fact), PhpRouteOutcome::Drop) {
            return false;
        }
        if let Some(&index) = self.indices.get(path) {
            self.links.settle(index, fact);
        }
        true
    }
}
