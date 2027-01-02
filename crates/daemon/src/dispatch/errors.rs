use crate::{DaemonError, wire::ErrorCode};
use rhumbly_adapters::lsp_live::LspLiveError;
use rhumbly_context::ContextError;
use rhumbly_index::IndexError;
use rhumbly_search::SearchError;

pub(super) fn map_daemon(err: &DaemonError) -> ErrorCode {
    match err {
        DaemonError::Unauthorized(_) => ErrorCode::Unauthorized,
        DaemonError::InvalidRequest(_)
        | DaemonError::Config(_)
        | DaemonError::Core(_)
        | DaemonError::Workspace(_)
        | DaemonError::UnsafePath { .. }
        | DaemonError::Protocol(_) => ErrorCode::InvalidRequest,
        DaemonError::Index(idx) => map_index(idx),
        DaemonError::Search(search) => map_search(search),
        DaemonError::Context(ctx) => map_context(ctx),
        DaemonError::Lsp(lsp) => map_lsp(lsp),
        DaemonError::Io { .. }
        | DaemonError::Ipc(_)
        | DaemonError::DuplicateRequestId(_)
        | DaemonError::FrameTooLarge(_)
        | DaemonError::Remote(_)
        | DaemonError::ServerThread => ErrorCode::Internal,
    }
}

fn map_lsp(err: &LspLiveError) -> ErrorCode {
    match err {
        LspLiveError::UntrustedServer => ErrorCode::Unauthorized,
        LspLiveError::Timeout | LspLiveError::Loading => ErrorCode::Timeout,
        LspLiveError::SourceChanged => ErrorCode::StaleSnapshot,
        LspLiveError::InvalidExecutable(_)
        | LspLiveError::InvalidToolchain(_)
        | LspLiveError::InvalidArg
        | LspLiveError::InvalidEnv
        | LspLiveError::WorkspaceSettings(_)
        | LspLiveError::InvalidWorkspaceRoot(_)
        | LspLiveError::InvalidUri(_)
        | LspLiveError::OutsideWorkspace(_)
        | LspLiveError::InvalidNewName
        | LspLiveError::Workspace(_)
        | LspLiveError::InvalidPosition => ErrorCode::InvalidRequest,
        LspLiveError::ServerExited
        | LspLiveError::ServerMissingComponent
        | LspLiveError::ServerMissingRuntime
        | LspLiveError::ServerCacheUnwritable
        | LspLiveError::ProjectNotLoaded
        | LspLiveError::ProjectLoadUnconfirmed
        | LspLiveError::UnsupportedMethod
        | LspLiveError::NoProject
        | LspLiveError::Io(_)
        | LspLiveError::MessageTooLarge { .. }
        | LspLiveError::HeaderTooLarge
        | LspLiveError::TooManyHeaderLines
        | LspLiveError::TooManyNotifications { .. }
        | LspLiveError::TooManyTargets { .. }
        | LspLiveError::Protocol(_)
        | LspLiveError::RpcError { .. }
        | LspLiveError::Json(_)
        | LspLiveError::Core(_) => ErrorCode::Internal,
    }
}

pub(super) fn map_index(err: &IndexError) -> ErrorCode {
    match err {
        IndexError::IndexLocked => ErrorCode::Busy,
        IndexError::NotIndexed | IndexError::SemanticGenerationChanged => ErrorCode::StaleSnapshot,
        IndexError::Workspace(_)
        | IndexError::Scip(_)
        | IndexError::EmptyGeneratedScip(_)
        | IndexError::RootMismatch { .. }
        | IndexError::TotalBytesExceeded(_)
        | IndexError::InvalidRoot(_)
        | IndexError::UnsafePurgePath(_)
        | IndexError::WatchInterval => ErrorCode::InvalidRequest,
        IndexError::Store(_)
        | IndexError::Io { .. }
        | IndexError::WatchStopped
        | IndexError::Watch { .. }
        | IndexError::Internal
        | IndexError::UnexpectedType { .. } => ErrorCode::Internal,
    }
}

pub(super) fn map_search(err: &SearchError) -> ErrorCode {
    match err {
        SearchError::Stale(_)
        | SearchError::FreshnessUnverified
        | SearchError::MissingExtractions(_)
        | SearchError::OutlinePathUnverified
        | SearchError::NoPublishedIndex
        | SearchError::ImplementationRevisionUnavailable
        | SearchError::KnowledgeRevisionStale
        | SearchError::AppRevisionChanged
        | SearchError::StaleRevision
        | SearchError::RevisionUnavailable => ErrorCode::StaleSnapshot,
        SearchError::EmptyPattern
        | SearchError::PatternTooLong
        | SearchError::LimitOutOfRange
        | SearchError::BudgetOutOfRange
        | SearchError::UnsupportedOutlineLanguage
        | SearchError::OutlinePathMissing
        | SearchError::InvalidSymbolQuery
        | SearchError::InvalidCallDepth
        | SearchError::InvalidPathDepth
        | SearchError::InvalidImplementationDepth
        | SearchError::NoCallDefinition
        | SearchError::InvalidPattern(_)
        | SearchError::AstLanguageRequired
        | SearchError::AstFiltersRequireMode
        | SearchError::AstIgnoreCase
        | SearchError::AstQuery(_)
        | SearchError::InvalidPathGlob
        | SearchError::UnknownAppAdapter
        | SearchError::UnknownAppCategory
        | SearchError::TimeoutOutOfRange
        | SearchError::RootMismatch(_) => ErrorCode::InvalidRequest,
        SearchError::DependencyScanIncomplete => ErrorCode::Timeout,
        SearchError::Index(idx) => map_index(idx),
        SearchError::AstExecution(_) | SearchError::Searcher(_) => ErrorCode::Internal,
    }
}

pub(super) fn map_context(err: &ContextError) -> ErrorCode {
    match err {
        ContextError::Stale(_)
        | ContextError::GenerationChanged
        | ContextError::NoPublishedIndex => ErrorCode::StaleSnapshot,
        ContextError::EmptyTask
        | ContextError::TaskTooLong
        | ContextError::NoTerms
        | ContextError::LimitOutOfRange
        | ContextError::BudgetOutOfRange
        | ContextError::UnknownTokenizer(_)
        | ContextError::TokenBudgetTooSmall(_)
        | ContextError::RootMismatch(_)
        | ContextError::MalformedHandle(_)
        | ContextError::HandleInvalidated(_) => ErrorCode::InvalidRequest,
        ContextError::Search(search) => map_search(search),
        ContextError::Index(idx) => map_index(idx),
    }
}
