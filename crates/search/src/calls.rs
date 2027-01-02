//! Pinned, grounded syntactic references and bounded name-match traversal (FR-03, FR-04).
//!
//! Lookups rank rows by extraction before expanding to published paths, so ordering is global
//! only within the candidate cap, the same contract as `rhumbly symbol`. A call links only to
//! definitions in its own language.

pub mod architecture;

mod aliases;
mod base_declarations;
mod callees;
mod callers;
mod cost;
mod endpoints;
mod files;
#[path = "graph/mod.rs"]
pub(crate) mod graph;
mod impact;
mod narrowing;
mod pack;
mod refs;
mod roots;
mod semantic;
pub(crate) mod source;
mod state;
mod types;
mod uncalled;
mod unlinked;

pub use cost::{
    CANDIDATE_SAMPLE, CompactCalleesBudget, CompactCallersBudget, CompactRefsBudget, callee_cost,
    caller_cost, definition_cost, link_cost, output_len, path_cost, shown_resolver, site_cost,
    step_cost, target_cost,
};
pub use files::{FILE_DEFINITION_CAP, FileDefinitions, file_definitions};
pub(crate) use impact::impact_callers;
pub use narrowing::path_qualifier_allows;
pub use types::*;

use crate::{
    MAX_PATTERN_BYTES, SearchError,
    deadline::Deadline,
    symbols::{SymbolHit, query::QualifiedQuery},
    validate_bounds,
};
use rhumbly_core::{Language, SymbolKind};
use rhumbly_index::{PublishedState, read_published_calls};
use rhumbly_store::{CallDefinition, CallSnapshot, StoreError, SymbolQuery};
pub(crate) use source::Grounder;
use state::State;
use std::path::{Path, PathBuf};

/// Default byte budget for caller results and root definitions.
pub const DEFAULT_CALLERS_BUDGET_BYTES: usize = 32_768;

/// Kinds a call or constructor-style `new` expression can reach. Types are included because
/// C# and PHP `new Foo()` names the type even when no explicit constructor is declared.
pub const INVOCABLE: &[SymbolKind] = &[
    SymbolKind::Function,
    SymbolKind::Method,
    SymbolKind::Constructor,
    SymbolKind::Macro,
    SymbolKind::Delegate,
    SymbolKind::Class,
    SymbolKind::Struct,
    SymbolKind::Record,
];

/// Finds call sites or traverses candidate links in one pinned read transaction.
pub fn find_calls(start: &Path, request: &CallRequest) -> Result<CallReport, SearchError> {
    find_calls_inner(start, request, None)
}

/// Looks up calls for a context query that already checked its pinned generation.
pub fn find_calls_in_context(
    start: &Path,
    request: &CallRequest,
    generation: rhumbly_store::GenerationId,
) -> Result<CallReport, SearchError> {
    find_calls_inner(start, request, Some(generation))
}

fn find_calls_inner(
    start: &Path,
    request: &CallRequest,
    checked: Option<rhumbly_store::GenerationId>,
) -> Result<CallReport, SearchError> {
    validate_bounds(request.limit, request.budget_bytes)?;
    let deadline = Deadline::after(request.timeout);
    let name = QualifiedQuery::parse(&request.query)?;
    let qualifier = match &request.operation {
        CallQuery::Refs { qualifier } => {
            if name.name() != request.query {
                return Err(SearchError::InvalidSymbolQuery);
            }
            qualifier.as_deref().map(normalize_qualifier).transpose()?
        }
        CallQuery::Callers { depth } if !(1..=MAX_CALLERS_DEPTH).contains(depth) => {
            return Err(SearchError::InvalidCallDepth);
        }
        CallQuery::Path { max_depth, .. } if !(1..=MAX_PATH_DEPTH).contains(max_depth) => {
            return Err(SearchError::InvalidPathDepth);
        }
        _ => None,
    };
    let result = read_published_calls(start, request.timeout, |workspace, snapshot| {
        let drift = crate::WorktreeCheck::unless_checked(
            checked,
            workspace,
            &snapshot.generation,
            &snapshot.files,
            deadline,
            |path| crate::freshness::structural(path, request.language),
        );
        if let Err(error) = drift.enforce(request.strict) {
            return Ok(Err(error));
        }
        let scope = Scope {
            root: &workspace.root,
            index_dir: workspace.index_dir(),
            qualifier: qualifier.as_deref(),
            deadline,
        };
        run(&scope, snapshot, request, &name, drift)
    })?;
    match result {
        PublishedState::Available { snapshot, .. } => snapshot,
        PublishedState::Unavailable(_) => Err(SearchError::NoPublishedIndex),
        PublishedState::RootMismatch { index_dir, .. } => Err(SearchError::RootMismatch(index_dir)),
    }
}

fn normalize_qualifier(qualifier: &str) -> Result<String, SearchError> {
    if qualifier.len() > MAX_PATTERN_BYTES {
        return Err(SearchError::PatternTooLong);
    }
    QualifiedQuery::parse(qualifier)?;
    Ok(qualifier.replace("::", ".").replace('\\', "."))
}

/// Workspace location and query-wide settings for one run.
struct Scope<'a> {
    root: &'a Path,
    index_dir: PathBuf,
    qualifier: Option<&'a str>,
    deadline: Deadline,
}

fn run(
    scope: &Scope<'_>,
    snapshot: &CallSnapshot<'_>,
    request: &CallRequest,
    name: &QualifiedQuery,
    drift: crate::WorktreeCheck,
) -> Result<Result<CallReport, SearchError>, StoreError> {
    let missing = state::missing(snapshot, request);
    if request.strict && missing > 0 {
        return Ok(Err(SearchError::MissingExtractions(missing)));
    }
    let ground = Grounder::new(
        scope.root,
        &snapshot.files,
        snapshot.generation.revision.as_ref(),
    );
    let mut state = State::new(request, snapshot, ground, scope.deadline);
    state.worktree = Some(drift);
    let mut roots = Vec::new();
    let results = match &request.operation {
        CallQuery::Refs { .. } => match refs::run(&mut state, name.name(), scope.qualifier)? {
            Ok(sites) => CallResults::Refs(sites),
            Err(error) => return Ok(Err(error)),
        },
        CallQuery::Callers { depth } => {
            roots = state.roots(name)?;
            let found = callers::traverse(&mut state, &roots, *depth)?;
            if found.is_empty() {
                uncalled::find(&mut state, name, &roots)?;
            }
            state.base_declarations = base_declarations::find(&mut state, &roots)?;
            CallResults::Callers(found)
        }
        CallQuery::Callees => {
            roots = state.roots(name)?;
            CallResults::Callees(callees::direct(&mut state, &roots)?)
        }
        CallQuery::Path { to, max_depth } => {
            let destination = match QualifiedQuery::parse(to) {
                Ok(destination) => destination,
                Err(error) => return Ok(Err(error)),
            };
            let (from, from_count) = state.resolve_roots(name, &request.query, false)?;
            let (destinations, to_count) = state.resolve_roots(&destination, to, false)?;
            if (from.is_empty() || destinations.is_empty()) && state.complete(missing) {
                return Ok(Err(SearchError::NoCallDefinition));
            }
            let start = endpoints::Endpoint::new(&request.query, from_count, &from);
            let end = endpoints::Endpoint::new(to, to_count, &destinations);
            let path = callers::find_path(&mut state, from, destinations, *max_depth)?;
            start.report(&mut state, "from", path.as_ref().map(|path| &path.start));
            let last = path.as_ref().map(|path| {
                path.steps
                    .last()
                    .map_or(&path.start, |step| &step.target.definition)
            });
            end.report(&mut state, "to", last);
            CallResults::Path(path.map(Box::new))
        }
    };
    Ok(state.finish(roots, results, missing, scope.index_dir.clone()))
}

type Root = (CallDefinition, SymbolHit);

/// PHP resolves function, method and class names without regard to ASCII case.
fn folds_case(language: Language) -> bool {
    language == Language::Php
}

/// Constructible and callable definitions named `name`, for ambiguity and callee targets.
fn invocable(name: &str, ignore_case: bool) -> SymbolQuery<'_> {
    SymbolQuery {
        name,
        ignore_case,
        kinds: INVOCABLE,
    }
}

/// A definition count that is a lower bound once `cap` or a path expansion cap is reached.
fn count(length: usize, cap: usize, expansion_capped: bool) -> DefinitionCount {
    DefinitionCount {
        count: length.min(cap),
        at_least: length > cap || expansion_capped,
    }
}
