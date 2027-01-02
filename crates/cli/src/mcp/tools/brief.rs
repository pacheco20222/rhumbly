//! Shorter wording for the tool list, which every MCP client loads before its first call.
//!
//! The CLI help stays the source for everything not listed here. An entry must keep the units,
//! defaults and trust warnings of the text it replaces; schema constraints are not affected.

/// The description of a tool, when shorter than the CLI's.
pub(super) fn tool(name: &str) -> Option<&'static str> {
    Some(match name {
        "search" => "Search indexed content or paths",
        "app" => "Find framework and infrastructure declarations",
        "symbol" => "Find definitions",
        "outline" => "List one file's definitions",
        "ast" => "Inspect a file's syntax tree",
        "refs" => "Find call sites by callee name",
        "callers" => "Find candidate callers by name, up to 10 levels",
        "callees" => "Find a definition's direct calls and candidate targets",
        "implementations" => "Find candidate implementations and overrides",
        "path" => "Shortest call path",
        "query" => "Read-only Cypher query",
        "architecture" => "Suggested modules, dependencies, cycles and entrypoints",
        "impact" => "Changed definitions, contracts, possible callers and test scope",
        "tests" => "Potentially affected tests for the working tree",
        "context" => "Ranked source context for a task within a budget",
        "expand" => "Verified bytes behind a `context` handle",
        "status" | "status_git" => "Compare the index with the workspace",
        "knowledge" => "Project knowledge and candidate citations",
        "deps" => "Package dependencies and service contracts",
        "graph" => "Explore the published graph",
        "semantic" => "Live navigation by a trusted language server",
        "diagnostics" => "Compiler and language server diagnostics",
        "targets" => "Build, test and run targets",
        "workspace" => "Git and build topology; no index needed",
        "traces_list" => "Runtime observations, separate from static facts",
        _ => return None,
    })
}

/// The description of one argument, when shorter than the CLI's.
pub(super) fn argument(tool: &str, name: &str) -> Option<&'static str> {
    let milliseconds = matches!(tool, "implementations" | "architecture" | "query");
    let diagnostics = matches!(tool, "semantic" | "diagnostics");
    Some(match (tool, name) {
        (_, "timeout") if milliseconds => "Deadline in ms; results may be incomplete",
        (_, "timeout") if diagnostics => "Seconds per language server exchange",
        ("graph", "timeout") => "Seconds; fail at the deadline",
        (_, "timeout") => "Seconds; then report what was gathered",
        ("search", "strict") => "Fail if an indexed file changed",
        ("symbol" | "refs" | "callers" | "callees" | "path", "strict") => {
            "Fail on missing extractions or stale files"
        }
        ("search" | "symbol" | "refs" | "callers" | "callees" | "path", "limit") => "Max results",
        ("symbol" | "refs" | "callers" | "callees" | "path", "lang") => "Restrict to a language",
        ("context", "lang") => "Restrict symbol, relationship and match candidates",
        ("search", "budget") => "Byte budget for results, excluding envelope and query",
        ("refs" | "callers" | "callees" | "path", "budget") => {
            "Byte budget (default 32768 for callers, else 16384)"
        }
        ("context", "budget") => "Bytes or tokens for the whole result",
        ("context", "task") => "Task, at most 4096 bytes; name symbols, paths or quoted strings",
        (_, "allow_external_targets") => "Read regular files outside the workspace, read-only",
        (_, "server") => "Override the language server executable",
        (_, "server_args") => "Server arguments, one per item",
        ("impact" | "tests", "budget") => "Byte budget for the whole report, with uncertainty",
        ("impact", "limit") => "Max changed files, symbols and dependents, each",
        ("impact" | "tests", "strict") => "Require a fresh index with extraction coverage",
        ("architecture", "limit") => "Max modules and edges each (default 256; 50 for JSON)",
        (_, "rev") => "Require this published Git revision",
        ("status", "paths") => "1 to 100 repository-relative files to check",
        ("semantic", "symbol") => "Take the position from this indexed symbol",
        (_, "language") if diagnostics => "Language preset when `path` is omitted",
        (_, "tokenizer") => "bytes (default) or rhumbly-code-v1",
        ("symbol", "source") => {
            "Include numbered source within budget; attributes and comments above may be omitted"
        }
        ("search", "mode") => {
            "auto: paths then literal text. Regex never spans lines. ast needs language and named captures"
        }
        _ => return None,
    })
}
