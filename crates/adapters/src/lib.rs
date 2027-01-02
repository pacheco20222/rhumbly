//! Versioned Tree-sitter extractors for syntactic definitions and call sites.
//!
//! Known Rust gaps include enum variants and foreign function declarations.
//! Known C# gaps include indexers, operators, and destructors.
//! Known PHP gaps include enum cases and promoted constructor properties.
//! Rust macro arguments are reparsed only when they form a bounded expression list.
//! C# and PHP explicit constructors
//! are included when their type name is spelled. PHP dynamic callees are counted as
//! dynamic calls. Call syntax without a spelled name is counted as unsupported:
//! Rust `(self.f)(1)`, `f()()` and `arr[0]()`, C# `(f)(1)` and target-typed `new()`,
//! and PHP first-class callables `foo(...)` and `new class {}`.
#![forbid(unsafe_code)]

pub mod application;
mod arity;
mod arity_go;
mod arity_script;
mod ast;
pub mod cargo_paths;
pub mod cross_repo;
mod import_names;
mod imports;
pub mod rust_modules;
pub use ast::{AstQuery, AstQueryError, CaptureStatus, MAX_AST_QUERY_BYTES};
mod calls;
mod contracts;
pub use contracts::{ContractShape, ContractShapes, extract_contracts};
mod grammar;
pub mod lsp_live;
mod names;
mod navigation_syntax;
pub use navigation_syntax::NavigationSyntax;
mod php_bases;
mod php_names;
pub use php_bases::{PhpBase, PhpBaseClauses, php_bases};
mod test_markers;
mod test_markers_go;
mod test_markers_script;
pub use test_markers::TestMarkers;
mod type_arity;
mod walk;

use rhumbly_core::{Extraction, Language, MAX_REFERENCES};
use std::{
    ops::ControlFlow,
    time::{Duration, Instant},
};
use thiserror::Error;
use tree_sitter::{ParseOptions, ParseState, Parser, Tree};

/// Stable extractor identity. Bump the suffix when the extractor's output changes.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, serde::Serialize)]
#[serde(transparent)]
pub struct ExtractorId(&'static str);

impl ExtractorId {
    /// The identifier persisted with each extraction.
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

/// Returns the current extractor for a supported language.
pub fn extractor_for(language: Language) -> &'static dyn StructuralExtractor {
    match language {
        Language::Rust => &TreeSitter(Language::Rust, ExtractorId("rhumbly.treesitter.rust/14")),
        Language::CSharp => &TreeSitter(
            Language::CSharp,
            ExtractorId("rhumbly.treesitter.csharp/23"),
        ),
        Language::Php => &TreeSitter(Language::Php, ExtractorId("rhumbly.treesitter.php/20")),
        Language::TypeScript => &TreeSitter(
            Language::TypeScript,
            ExtractorId("rhumbly.treesitter.typescript/5"),
        ),
        Language::JavaScript => &TreeSitter(
            Language::JavaScript,
            ExtractorId("rhumbly.treesitter.javascript/5"),
        ),
        Language::Go => &TreeSitter(Language::Go, ExtractorId("rhumbly.treesitter.go/4")),
        Language::Python => {
            &TreeSitter(Language::Python, ExtractorId("rhumbly.treesitter.python/5"))
        }
    }
}

/// Resource bounds for parsing and extracting a single source file.
#[derive(Clone, Copy, Debug)]
pub struct ExtractLimits {
    /// Maximum size of a source file accepted by the parser.
    pub max_input_bytes: usize,
    /// Maximum number of emitted symbols.
    pub max_symbols: usize,
    /// Maximum number of emitted references.
    pub max_references: usize,
    /// Maximum elapsed time for extraction.
    pub timeout: Duration,
    /// Maximum syntax tree depth to visit, with the root at zero.
    pub max_depth: usize,
}

impl Default for ExtractLimits {
    fn default() -> Self {
        Self {
            max_input_bytes: 1_048_576,
            max_symbols: 50_000,
            max_references: MAX_REFERENCES,
            timeout: Duration::from_secs(2),
            max_depth: 256,
        }
    }
}

/// A structural extraction could not complete.
#[derive(Debug, Error)]
pub enum AdapterError {
    /// The configured deadline expired.
    #[error("structural extraction timed out")]
    Timeout,
    /// The grammar or parser could not produce a syntax tree.
    #[error("structural parser failed")]
    ParseFailed,
    /// The source exceeds the configured input limit.
    #[error("structural extraction input exceeds the configured byte limit")]
    InputTooLarge,
}

/// Versioned extractor of file-local syntax.
pub trait StructuralExtractor: Sync {
    /// Identifier for caching and provenance.
    fn id(&self) -> ExtractorId;
    /// Language accepted by this extractor.
    fn language(&self) -> Language;
    /// Parses source bytes and collects explicit definitions and call sites.
    fn extract(&self, source: &[u8], limits: &ExtractLimits) -> Result<Extraction, AdapterError>;
}

struct TreeSitter(Language, ExtractorId);

impl StructuralExtractor for TreeSitter {
    fn id(&self) -> ExtractorId {
        self.1
    }
    fn language(&self) -> Language {
        self.0
    }

    fn extract(&self, source: &[u8], limits: &ExtractLimits) -> Result<Extraction, AdapterError> {
        if source.len() > limits.max_input_bytes || u32::try_from(source.len()).is_err() {
            return Err(AdapterError::InputTooLarge);
        }
        let started = Instant::now();
        let tree = parse(self.0, source, started, limits.timeout)?;
        walk::extract(self.0, &tree, source, limits, started)
    }
}

fn parse(
    language: Language,
    source: &[u8],
    started: Instant,
    timeout: Duration,
) -> Result<Tree, AdapterError> {
    parse_with_dialect(language, source, started, timeout).map(|(tree, _)| tree)
}

// A content-only choice keeps extraction cache entries valid for identical bytes
// at different paths, while preserving non-JSX TypeScript syntax.
fn parse_with_dialect(
    language: Language,
    source: &[u8],
    started: Instant,
    timeout: Duration,
) -> Result<(Tree, bool), AdapterError> {
    let tree = parse_grammar(language, false, source, started, timeout)?;
    if language == Language::TypeScript && tree.root_node().has_error() {
        let tsx = parse_grammar(language, true, source, started, timeout)?;
        if !tsx.root_node().has_error() {
            return Ok((tsx, true));
        }
    }
    Ok((tree, false))
}

fn parse_grammar(
    language: Language,
    tsx: bool,
    source: &[u8],
    started: Instant,
    timeout: Duration,
) -> Result<Tree, AdapterError> {
    if timeout.is_zero() {
        return Err(AdapterError::Timeout);
    }
    let mut parser = Parser::new();
    parser
        .set_language(&grammar::tree_sitter_language(language, tsx))
        .map_err(|_| AdapterError::ParseFailed)?;
    let mut timed_out = false;
    let mut progress = |_: &ParseState| {
        timed_out = started.elapsed() >= timeout;
        if timed_out {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    let tree = parser.parse_with_options(
        &mut |offset, _| source.get(offset..).unwrap_or_default(),
        None,
        Some(ParseOptions::new().progress_callback(&mut progress)),
    );
    if timed_out || started.elapsed() >= timeout {
        return Err(AdapterError::Timeout);
    }
    tree.ok_or(AdapterError::ParseFailed)
}

pub mod knowledge;
pub mod scip;
pub mod syntax_tree;
mod unparsed;
pub use unparsed::{LineRange, MAX_UNPARSED_RANGES, UnparsedLines, unparsed_lines};
