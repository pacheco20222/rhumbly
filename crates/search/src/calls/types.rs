use crate::{
    BudgetFormat,
    symbols::{SymbolHit, SymbolProvenance},
};
use rhumbly_core::{
    ByteRange, Certainty, Language, ReceiverKind, ReferenceKind, RelativePath, SymbolKind,
};
use std::{borrow::Cow, time::Duration};

mod report;
mod supplement;
pub use report::CallReport;
pub use supplement::{BaseDeclarations, TextReference};

/// Maximum and default number of edges for a path query.
pub const MAX_PATH_DEPTH: usize = 10;
/// Maximum search depth for incoming calls.
pub const MAX_CALLERS_DEPTH: usize = 10;

/// Call-site operation over the published generation.
pub enum CallQuery {
    /// Search for a literal callee spelling, optionally with a normalized qualifier.
    Refs {
        /// Plain path qualifier with dot-separated segments that a site must carry.
        qualifier: Option<String>,
    },
    /// Walk incoming name-match candidates in breadth-first order.
    Callers {
        /// Number of caller levels to expand, between 1 and MAX_CALLERS_DEPTH.
        depth: usize,
    },
    /// Find direct call sites and possible definitions.
    Callees,
    /// Find a shortest directed path from the request's query to a definition.
    Path {
        /// Exact or qualified destination name.
        to: String,
        /// Maximum number of edges, between 1 and MAX_PATH_DEPTH.
        max_depth: usize,
    },
}

impl CallQuery {
    /// Versioned CLI schema for this operation.
    pub const fn schema(&self) -> &'static str {
        match self {
            Self::Refs { .. } => "rhumbly.refs.v1",
            Self::Callers { .. } => "rhumbly.callers.v1",
            Self::Callees => "rhumbly.callees.v1",
            Self::Path { .. } => "rhumbly.path.v1",
        }
    }
}

/// Resource bounds for one call query. Reaching one is reported as a truncation reason.
#[derive(Clone, Copy, Debug)]
pub struct CallLimits {
    /// Most name-index rows or definition rows examined per lookup.
    pub candidate_cap: usize,
    /// Most call rows examined by one traversal across all of its lookups.
    pub scan_cap: usize,
    /// Most distinct definitions a traversal visits.
    pub node_cap: usize,
    /// Most candidate targets listed for one call site.
    pub target_cap: usize,
    /// Largest definition count reported before it becomes a lower bound.
    pub count_cap: usize,
    /// Most results counted past a closed budget or limit before the count is a lower bound.
    pub omitted_cap: usize,
}

impl Default for CallLimits {
    fn default() -> Self {
        Self {
            candidate_cap: crate::symbols::CANDIDATE_CAP,
            scan_cap: 100_000,
            node_cap: 1_000,
            target_cap: 20,
            count_cap: 1_000,
            omitted_cap: 1_000,
        }
    }
}

/// Filters and resource limits for a call query.
pub struct CallRequest {
    /// Callee name for refs, or a possibly qualified definition name for traversal.
    pub query: String,
    /// Operation to run.
    pub operation: CallQuery,
    /// Restrict results and definition candidates to one structural language.
    pub language: Option<Language>,
    /// Match the initial query with ASCII case folding.
    pub ignore_case: bool,
    /// Maximum number of sites or links returned.
    pub limit: usize,
    /// Byte budget for the results and root definition arrays.
    pub budget_bytes: usize,
    /// Output format the budget is charged for.
    pub format: BudgetFormat,
    /// The output lists every name-matched candidate instead of a sample per call site.
    pub all_candidates: bool,
    /// Compact `callers`, `callees` and `refs` output prints one indented snippet line per call.
    pub snippet: bool,
    /// Refuse missing extraction coverage or stale examined files.
    pub strict: bool,
    /// Wall-clock limit. When it passes, the query stops and reports `query_timeout`.
    pub timeout: Duration,
    /// Internal bounds. Use `CallLimits::default()` unless testing a cap.
    pub limits: CallLimits,
}

/// Short description of a site's enclosing definition.
pub struct Enclosing {
    /// Kind of the enclosing definition.
    pub kind: SymbolKind,
    /// Dot-qualified name of the enclosing definition.
    pub qualified_name: String,
}

impl From<&SymbolHit> for Enclosing {
    fn from(hit: &SymbolHit) -> Self {
        Self {
            kind: hit.kind,
            qualified_name: hit.qualified_name.clone(),
        }
    }
}

/// Explicit, source-grounded call site.
pub struct CallSite {
    /// Repository-relative path of the call.
    pub path: RelativePath,
    /// Language of the file.
    pub language: Language,
    /// Syntactic role of the site.
    pub kind: ReferenceKind,
    /// Callee spelling, the last segment of the called path.
    pub name: String,
    /// Syntactic form of the receiver.
    pub receiver: ReceiverKind,
    /// Syntactic type hint for an expression receiver.
    pub receiver_type: Option<String>,
    /// Plain path qualifier with dot-separated segments, when the grammar guarantees one.
    pub qualifier: Option<String>,
    /// One-based line of the callee name.
    pub line: u64,
    /// One-based byte column of the callee name.
    pub column: u64,
    /// Half-open byte range of the call expression.
    pub range: ByteRange,
    /// Half-open byte range of the name token.
    pub name_range: ByteRange,
    /// Source line around the name, capped on a character boundary.
    pub snippet: String,
    /// Innermost indexed definition enclosing the call, when present.
    pub enclosing: Option<Enclosing>,
    /// Explicit syntactic evidence anchored to the published source.
    pub provenance: SymbolProvenance,
}

/// Number of indexed definitions, including separate published paths, or of results.
#[derive(Clone, Copy, Default)]
pub struct DefinitionCount {
    /// Counted items, at most the cap that applies.
    pub count: usize,
    /// The count is a lower bound because a cap was reached.
    pub at_least: bool,
}

/// A possible target. The definition itself retains its explicit provenance.
pub struct CandidateTarget {
    /// Definition whose name matches the call.
    pub definition: SymbolHit,
    /// `VerifiedStatic` for SCIP, `Inferred` for receiver evidence, and `Candidate` for name-only links.
    pub certainty: Certainty,
    /// How the target was found: `scip`, `name_match`, `own_type`, `receiver_type`, `macro`, `same_file`, `same_package` or `imported`.
    pub resolution: &'static str,
    /// Versioned resolver label.
    pub resolver: Cow<'static, str>,
}

/// One incoming link backed by a call site's syntax.
pub struct CallerLink {
    /// The call, with explicit provenance.
    pub site: CallSite,
    /// The definition the call may reach.
    pub target: CandidateTarget,
    /// Further overloads of `target` that the same call may reach. The call is one result.
    pub other_targets: Vec<CandidateTarget>,
    /// Indexed definitions sharing the target spelling in the target's language.
    pub ambiguity: DefinitionCount,
    /// Breadth-first distance from a query definition.
    pub depth: usize,
}

/// Calls whose method name matches but whose receiver has a class nothing states, such as PHP
/// `$class::find()` or `Vendor::make()->find()`. The name alone is no evidence of a target.
#[derive(Default)]
pub struct UnlinkedCalls {
    /// Distinct call sites.
    pub count: DefinitionCount,
    /// The first of them, as far as the budget allows.
    pub examples: Vec<UnlinkedCall>,
}

/// The location of one call that was not linked.
pub struct UnlinkedCall {
    pub path: RelativePath,
    pub line: u64,
    pub column: u64,
}

/// Incoming links grouped by the source definition, or by path for top-level calls.
pub struct CallerGroup {
    /// Enclosing definition, absent for top-level calls.
    pub caller: Option<SymbolHit>,
    /// Links from this caller in deterministic order.
    pub links: Vec<CallerLink>,
}

/// A direct call and its bounded set of candidate targets.
pub struct Callee {
    /// The matched definition that contains the call.
    pub definition: SymbolHit,
    /// The call, with explicit provenance.
    pub site: CallSite,
    /// Grounded candidate definitions, at most the target cap.
    pub targets: Vec<CandidateTarget>,
    /// Indexed definitions sharing the call-site spelling in the site's language.
    pub total: DefinitionCount,
    /// No definition with the callee's name is indexed. A site whose receiver evidence removed
    /// every indexed definition is not unresolved: see `targets_excluded_narrowing`.
    pub unresolved: bool,
    /// Candidates whose file changed or whose row failed grounding, so none is listed.
    pub targets_excluded_stale: usize,
    /// Indexed definitions of the name that receiver narrowing removed. With no listed target
    /// and `unresolved` false, the receiver evidence ruled out every indexed definition.
    pub targets_excluded_narrowing: usize,
    /// `VerifiedStatic` when backed by SCIP, `Candidate` when a definition with the name is
    /// indexed, otherwise `Unresolved`.
    pub certainty: Certainty,
}

/// One directed step with the call-site evidence and its resolution.
pub struct PathStep {
    /// Grounded call site in the preceding definition.
    pub site: CallSite,
    /// Next definition and the resolver's certainty for the edge.
    pub target: CandidateTarget,
}

/// One shortest path in the examined call graph.
pub struct CallPath {
    /// The starting definition. A zero-edge path consists of this definition alone.
    pub start: SymbolHit,
    /// Steps in source-to-destination order.
    pub steps: Vec<PathStep>,
}

/// A bounded sample of the indexed definitions matching a path endpoint.
pub struct PathEndpoint {
    pub role: &'static str,
    pub name: String,
    pub matched: DefinitionCount,
    pub definitions: Vec<EndpointDefinition>,
    /// Whether the reported path used a definition of this name.
    pub on_path: bool,
}

/// Location and display name of a grounded endpoint definition.
#[derive(Clone)]
pub struct EndpointDefinition {
    pub path: RelativePath,
    pub line: u64,
    pub column: u64,
    pub qualified_name: String,
    pub used: bool,
}

/// Call results in operation-specific wire order.
pub enum CallResults {
    /// Call sites in deterministic order.
    Refs(Vec<CallSite>),
    /// Caller groups ordered by depth, then path and offset.
    Callers(Vec<CallerGroup>),
    /// Direct calls per matched definition.
    Callees(Vec<Callee>),
    /// At most one complete path.
    Path(Option<Box<CallPath>>),
}
