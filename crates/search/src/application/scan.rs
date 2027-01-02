use super::{
    ApplicationHit, ApplicationRequest, ApplicationResponse,
    route_links::{RouteScan, Settled},
};
use crate::{Deadline, coverage_reason::note, read_verified};
use rhumbly_adapters::application::{self as registry, AppCategory, AppFact, AppLimits};
use rhumbly_core::{ContentHash, RelativePath};
use rhumbly_store::FileRecord;

pub(super) const MAX_SCAN_BYTES: u64 = 128 << 20;
const MAX_RESULT_BYTES: usize = 1 << 20;

pub(super) fn scan(
    request: &ApplicationRequest,
    deadline: Deadline,
    root: &std::path::Path,
    files: &[FileRecord],
    mut routes: Option<&mut RouteScan<'_>>,
    response: &mut ApplicationResponse,
) -> bool {
    let mut buffer = Vec::new();
    let mut scan_bytes = 0_u64;
    let mut result_bytes = 0;
    let mut results_full = false;
    for file in files {
        if deadline.expired() {
            note(&mut response.partial_reasons, "deadline", Some(&file.path));
            response.truncated = true;
            return true;
        }
        let path = file.path.as_str();
        let mut adapters = selected_adapters(request, path).peekable();
        if adapters.peek().is_none() {
            continue;
        }
        if results_full && !request.strict {
            note(
                &mut response.partial_reasons,
                "result limit",
                Some(&file.path),
            );
            response.truncated = true;
            return true;
        }
        response.examined_files += 1;
        let Some(hash) = scan_file(root, file, &mut buffer, response, &mut scan_bytes) else {
            continue;
        };
        if results_full {
            response.truncated = true;
            continue;
        }
        let mut facts = Vec::new();
        let mut incomplete = false;
        for adapter in adapters {
            let extracted = adapter.extract(
                path,
                &buffer,
                AppLimits {
                    timeout: deadline.remaining(),
                    ..AppLimits::default()
                },
            );
            incomplete |= extracted.truncated;
            facts.extend(extracted.facts);
        }
        if incomplete {
            let reason = if deadline.expired() {
                "deadline"
            } else {
                "extraction limit"
            };
            note(&mut response.partial_reasons, reason, Some(&file.path));
        }
        response.incomplete_files += usize::from(incomplete);
        response.truncated |= incomplete;
        facts.sort_by(|left, right| fact_key(left).cmp(&fact_key(right)));
        results_full = collect(
            request,
            response,
            FileEvidence {
                path: &file.path,
                file_hash: hash,
                bytes: &buffer,
            },
            facts,
            routes.as_deref_mut(),
            &mut result_bytes,
        );
    }
    response.truncated |= results_full;
    false
}

pub(super) fn selected_adapters<'a>(
    request: &'a ApplicationRequest,
    path: &'a str,
) -> impl Iterator<Item = &'static dyn registry::AppAdapter> + 'a {
    registry::adapters().iter().copied().filter(move |adapter| {
        adapter.supports(path)
            && request
                .category
                .as_deref()
                .is_none_or(|cat| adapter.supports_category(cat))
            && request
                .adapter
                .as_deref()
                .is_none_or(|id| id == adapter.descriptor().id)
    })
}

fn scan_file(
    root: &std::path::Path,
    file: &FileRecord,
    buffer: &mut Vec<u8>,
    response: &mut ApplicationResponse,
    scan_bytes: &mut u64,
) -> Option<ContentHash> {
    let hash = file.content_hash.filter(|_| {
        file.size <= registry::MAX_APP_INPUT_BYTES as u64
            && scan_bytes.saturating_add(file.size + 1) <= MAX_SCAN_BYTES
    });
    let Some(hash) = hash else {
        let reason =
            if file.content_hash.is_none() || file.size > registry::MAX_APP_INPUT_BYTES as u64 {
                "unreadable or oversized file"
            } else {
                "extraction limit"
            };
        note(&mut response.partial_reasons, reason, Some(&file.path));
        response.incomplete_files += 1;
        response.truncated = true;
        return None;
    };
    *scan_bytes += file.size + 1;
    if !read_verified(root, file, &hash, buffer) {
        note(&mut response.partial_reasons, "stale", Some(&file.path));
        response.stale_files += 1;
        return None;
    }
    Some(hash)
}

fn fact_key(fact: &AppFact) -> (u64, u64, AppCategory, &str) {
    (
        fact.byte_range.start(),
        fact.byte_range.end(),
        fact.category,
        &fact.name,
    )
}

struct FileEvidence<'a> {
    path: &'a RelativePath,
    file_hash: ContentHash,
    bytes: &'a [u8],
}

/// Counts 1-based line numbers from the last offset asked, so nearby offsets cost little.
struct LineCursor<'a> {
    bytes: &'a [u8],
    offset: usize,
    line: usize,
}

impl<'a> LineCursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            offset: 0,
            line: 1,
        }
    }

    fn line_at(&mut self, byte_offset: u64) -> usize {
        let target = usize::try_from(byte_offset)
            .unwrap_or(self.bytes.len())
            .min(self.bytes.len());
        let between = self.offset.min(target)..self.offset.max(target);
        let breaks = self.bytes[between]
            .iter()
            .filter(|&&byte| byte == b'\n')
            .count();
        if target < self.offset {
            self.line -= breaks;
        } else {
            self.line += breaks;
        }
        self.offset = target;
        self.line
    }
}

fn collect(
    request: &ApplicationRequest,
    response: &mut ApplicationResponse,
    evidence: FileEvidence<'_>,
    facts: Vec<AppFact>,
    mut routes: Option<&mut RouteScan<'_>>,
    result_bytes: &mut usize,
) -> bool {
    let mut lines = LineCursor::new(evidence.bytes);
    for mut fact in facts {
        let settled = routes.as_deref_mut().map_or(Settled::Done(None), |routes| {
            routes.settle(evidence.path, &mut fact)
        });
        if matches!(settled, Settled::Drop) {
            continue;
        }
        if matches!(settled, Settled::Limited) {
            response.truncated = true;
            note(
                &mut response.partial_reasons,
                "extraction limit",
                Some(evidence.path),
            );
        }
        let matches = matches_filters(request, &fact);
        // The query may name the URL that the unread file would have supplied.
        if let (Settled::Hidden, Some(routes)) = (&settled, routes.as_deref())
            && (matches || request.query.is_some())
        {
            let (reason, example) = routes.gap();
            note(&mut response.partial_reasons, reason, example);
            response.hidden_prefixes = true;
        }
        if !matches {
            continue;
        }
        let cost = 512
            + 6 * (evidence.path.as_str().len()
                + fact.name.len()
                + fact.target.as_ref().map_or(0, String::len));
        if response.facts.len() >= request.limit
            || result_bytes.saturating_add(cost) > MAX_RESULT_BYTES
        {
            response.truncated = true;
            return true;
        }
        *result_bytes += cost;
        let line = lines.line_at(fact.anchor);
        let prefix_source = match settled {
            Settled::Done(source) => source,
            Settled::Hidden | Settled::Drop | Settled::Limited => None,
        };
        response.facts.push(ApplicationHit {
            path: evidence.path.clone(),
            revision: response.revision.clone(),
            file_hash: evidence.file_hash,
            line,
            fact,
            handler_location: None,
            prefix_source,
        });
    }
    response.facts.len() >= request.limit
}

fn matches_filters(request: &ApplicationRequest, fact: &AppFact) -> bool {
    request
        .category
        .as_deref()
        .is_none_or(|category| fact.category.as_str() == category)
        && request.query.as_deref().is_none_or(|query| {
            fact.name.contains(query)
                || fact
                    .target
                    .as_deref()
                    .is_some_and(|target| target.contains(query))
        })
}
