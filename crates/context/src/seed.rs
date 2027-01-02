use rhumbly_core::{ByteRange, Certainty, ContentHash, RelativePath};
use rhumbly_search::symbols::SymbolHit;

/// A candidate channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Channel {
    /// Exact and qualified symbol lookup.
    Symbol,
    /// Path substring search.
    Path,
    /// Literal content search.
    Lexical,
    /// One-hop candidate callers of a top symbol hit.
    Callers,
    /// One-hop candidate callees of a top symbol hit.
    Callees,
    /// Definitions covering several plain words of the task.
    Words,
}

impl Channel {
    /// Every channel in report order.
    pub const ALL: [Self; 6] = [
        Self::Symbol,
        Self::Path,
        Self::Lexical,
        Self::Callers,
        Self::Callees,
        Self::Words,
    ];

    /// Returns the stable wire label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Symbol => "symbol",
            Self::Path => "path",
            Self::Lexical => "lexical",
            Self::Callers => "callers",
            Self::Callees => "callees",
            Self::Words => "words",
        }
    }
}

/// Why a unit was selected by one ranked list. Each (channel, term, via) is one RRF list.
#[derive(Clone, Debug, PartialEq)]
pub struct Evidence {
    /// Channel that produced the candidate.
    pub channel: Channel,
    /// Task term or sub-word that matched. Absent for relationship channels.
    pub term: Option<String>,
    /// Definition whose call link produced the candidate. Only for relationship channels.
    pub via: Option<String>,
    /// `explicit` for source facts, `candidate` for name-matched call links.
    pub certainty: Certainty,
    /// How a relationship was found, using the traversal resolution for call links.
    pub resolution: Option<&'static str>,
    /// One-based position in the ranked list.
    pub rank: usize,
    /// The originating term is a generic, high-degree name.
    pub generic: bool,
    /// A qualified task term matched this definition's qualified name.
    pub identity: bool,
    /// An exact-case plain identifier matched few definitions, none of them generic.
    pub exact_name: bool,
    /// Multiplier on this list's reciprocal-rank contribution, rounded to 6 decimals.
    pub weight: f64,
}

impl Evidence {
    /// The identity of the ranked list this entry came from.
    pub(crate) fn list_key(&self) -> (Channel, Option<&str>, Option<&str>) {
        (self.channel, self.term.as_deref(), self.via.as_deref())
    }
}

/// What a candidate points at, before it becomes a unit.
pub(crate) enum Anchor {
    /// A definition range.
    Definition(Box<SymbolHit>),
    /// A source span, resolved to an enclosing definition or a line window.
    Span(ByteRange),
    /// A whole file, resolved to the file or its head.
    File,
}

/// One candidate fact from one channel.
pub(crate) struct Seed {
    pub(crate) path: RelativePath,
    pub(crate) hash: ContentHash,
    pub(crate) extractor: String,
    pub(crate) anchor: Anchor,
    pub(crate) evidence: Evidence,
}
