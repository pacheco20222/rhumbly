use super::{hierarchy::Chain, last_segment, module_path::admissible, path_qualifier_allows, same};
use crate::{
    calls::{CandidateTarget, cost::NAME_MATCH},
    symbols::SymbolHit,
};
use rhumbly_core::{ByteRange, Certainty, PlainScope, ReceiverKind, RelativePath, SymbolKind};
use rhumbly_store::{CallDefinition, is_go_package_file};
use std::borrow::Cow;

#[derive(Clone, Copy)]
pub(in crate::calls) enum HierarchyEvidence {
    Own,
    Receiver,
    Chain,
    Scoped,
    /// A base of the written class, known only by its short name.
    ShortBaseName,
}

pub(in crate::calls) enum Targets<'a> {
    Name,
    Empty,
    Local {
        member: Option<String>,
        fold: bool,
    },
    BaseFallback {
        name: String,
        fold: bool,
    },
    RustOwn {
        owner: Option<String>,
        member: Option<String>,
    },
    RustReceiver(&'a str),
    /// The type written before a method value, compared without its indexed hierarchy.
    WrittenOwner(String),
    /// The PHP class written before `::`, by its full name.
    WrittenClass(String),
    /// Name matches in a container of this short name.
    NamedContainer(String),
    /// Nothing says which class the receiver has.
    UnknownReceiver,
    /// The definitions of one file that a Rust path or `use` names.
    RustDefined {
        file: String,
        starts: Vec<u64>,
        imported: bool,
        /// The module has one definition of the name.
        certain: bool,
    },
    /// A Rust `use` rename of a name that no module is proven to define.
    RustRenamed(String),
    /// A Rust path that ends in a type, which never names a free function.
    RustTypePath,
    /// A Rust macro invocation links only to macro definitions.
    Macro {
        receiver: ReceiverKind,
        qualifier: Option<&'a str>,
    },
    /// A plain call proven to reach the unique function in the same file or Go package.
    Plain {
        scope: PlainScope,
        path: &'a RelativePath,
    },
    /// A call proven through TypeScript, JavaScript or Python imports to reach one top-level
    /// function in `path`.
    Imported {
        path: RelativePath,
        name_range: Option<ByteRange>,
    },
    /// A Go `pkg.F()` call proven through `go.mod` to reach the unique non-test function in `dir`.
    GoImportedFunc {
        dir: String,
    },
    /// A Go `x.M()` call whose receiver type `pkg.T` resolves through `go.mod` to `T` in `dir`.
    GoImportedMethod {
        dir: String,
        container: String,
    },
    Hierarchy {
        chain: Chain,
        level: u8,
        evidence: HierarchyEvidence,
    },
    Extension {
        chain: Chain,
        evidence: HierarchyEvidence,
    },
}

/// `crate::name!()` names no module or type, so it stays open to every macro of the name.
fn keywords_only(qualifier: &str, definition: &CallDefinition) -> bool {
    admissible(qualifier, definition)
        && qualifier
            .split('.')
            .all(|segment| matches!(segment, "crate" | "self" | "super"))
}

impl Targets<'_> {
    pub(in crate::calls) fn allows(&self, definition: &CallDefinition) -> bool {
        let container = definition.symbol.container.as_deref();
        match self {
            Self::Name => true,
            Self::Empty | Self::UnknownReceiver => false,
            Self::RustDefined { file, starts, .. } => {
                definition.symbol.path.as_str() == file
                    && definition
                        .symbol
                        .range
                        .is_some_and(|range| starts.contains(&range.start()))
            }
            Self::RustRenamed(qualifier) => admissible(qualifier, definition),
            Self::RustTypePath => definition.symbol.kind != SymbolKind::Function,
            Self::Local { member, fold } => same(container, member.as_deref(), *fold),
            Self::BaseFallback { name, fold } => {
                !same(container.and_then(last_segment), Some(name), *fold)
            }
            Self::RustOwn { owner, member } => {
                same(container, owner.as_deref(), false)
                    || same(container, member.as_deref(), false)
            }
            Self::RustReceiver(name) => same(container.and_then(last_segment), Some(name), false),
            Self::WrittenOwner(name) => same(container.and_then(last_segment), Some(name), false),
            Self::WrittenClass(name) => same(container, Some(name), true),
            Self::NamedContainer(name) => same(container.and_then(last_segment), Some(name), true),
            Self::Macro {
                receiver,
                qualifier,
            } => {
                definition.symbol.kind == SymbolKind::Macro
                    && (path_qualifier_allows(*receiver, *qualifier, container, false)
                        || qualifier.is_some_and(|path| keywords_only(path, definition)))
            }
            Self::Plain { scope, path } => {
                definition.symbol.kind == SymbolKind::Function
                    && (*scope != PlainScope::Package || container.is_none())
                    && scope.reaches(path, &definition.symbol.path)
            }
            Self::Imported { path, name_range } => {
                definition.symbol.kind == SymbolKind::Function
                    && container.is_none()
                    && definition.symbol.path == *path
                    && name_range.is_none_or(|range| definition.symbol.name_range == Some(range))
            }
            Self::GoImportedFunc { dir } => {
                definition.symbol.kind == SymbolKind::Function
                    && container.is_none()
                    && is_go_package_file(&definition.symbol.path, dir)
            }
            Self::GoImportedMethod { dir, container: ty } => {
                definition.symbol.kind == SymbolKind::Method
                    && container == Some(ty.as_str())
                    && is_go_package_file(&definition.symbol.path, dir)
            }
            Self::Hierarchy { chain, level, .. } => chain.level(definition) == Some(*level),
            Self::Extension { chain, .. } => chain.matches_extension(definition),
        }
    }

    pub(in crate::calls) fn target(&self, definition: SymbolHit) -> CandidateTarget {
        let (certainty, resolution, resolver) = self.labels();
        CandidateTarget {
            definition,
            certainty,
            resolution,
            resolver: Cow::Borrowed(resolver),
        }
    }

    pub(in crate::calls) fn labels(&self) -> (Certainty, &'static str, &'static str) {
        match self {
            Self::Name
            | Self::Empty
            | Self::UnknownReceiver
            | Self::BaseFallback { .. }
            | Self::WrittenOwner(_)
            | Self::NamedContainer(_)
            | Self::RustRenamed(_)
            | Self::RustTypePath => (Certainty::Candidate, NAME_MATCH, "rhumbly.namematch/1"),
            Self::RustDefined { certain: false, .. } => {
                (Certainty::Candidate, NAME_MATCH, "rhumbly.namematch/1")
            }
            Self::RustDefined { imported: true, .. } => {
                (Certainty::Inferred, "imported", "rhumbly.import/1")
            }
            Self::RustDefined { .. } => {
                (Certainty::Inferred, "module_path", "rhumbly.modulepath/1")
            }
            Self::WrittenClass(_) => (
                Certainty::Inferred,
                "receiver_type",
                "rhumbly.receivertype/2",
            ),
            Self::RustOwn { .. } => (Certainty::Inferred, "own_type", "rhumbly.owntype/1"),
            Self::RustReceiver(_) => (
                Certainty::Inferred,
                "receiver_type",
                "rhumbly.receivertype/1",
            ),
            Self::Macro { .. } => (Certainty::Inferred, "macro", "rhumbly.macro/1"),
            Self::Plain { scope, .. } => (
                Certainty::Inferred,
                match scope {
                    PlainScope::File => "same_file",
                    PlainScope::Package => "same_package",
                },
                "rhumbly.plaincall/1",
            ),
            Self::Imported { .. } | Self::GoImportedFunc { .. } => {
                (Certainty::Inferred, "imported", "rhumbly.import/1")
            }
            Self::GoImportedMethod { .. } => (
                Certainty::Inferred,
                "receiver_type",
                "rhumbly.receivertype/2",
            ),
            Self::Hierarchy { evidence, .. } | Self::Extension { evidence, .. } => match evidence {
                HierarchyEvidence::Own => (Certainty::Inferred, "own_type", "rhumbly.owntype/2"),
                HierarchyEvidence::Receiver => (
                    Certainty::Inferred,
                    "receiver_type",
                    "rhumbly.receivertype/2",
                ),
                HierarchyEvidence::Chain => (
                    Certainty::Inferred,
                    "receiver_type",
                    "rhumbly.receivertype/3",
                ),
                HierarchyEvidence::ShortBaseName => {
                    (Certainty::Candidate, NAME_MATCH, "rhumbly.namematch/1")
                }
                HierarchyEvidence::Scoped => (
                    Certainty::Inferred,
                    "receiver_type",
                    "rhumbly.receivertype/4",
                ),
            },
            Self::Local { .. } => (Certainty::Inferred, "own_type", "rhumbly.owntype/2"),
        }
    }
}
