//! Candidate channels. Each channel turns task terms into ranked lists of [`Seed`]s through
//! the existing search engine; no retrieval logic lives here.

mod links;
mod relations;
mod symbols;
mod text;
mod words;

pub(crate) use relations::relationships;
pub(crate) use symbols::symbols;
pub(crate) use text::{lexical, paths};
pub(crate) use words::words;

use crate::{Evidence, Run};
use rhumbly_core::{RelativePath, language_for_path};

/// List weight of a generic, high-degree term.
pub(super) const GENERIC_WEIGHT: f64 = 0.5;

/// List weight of an ordinary word that is only presumed to be an identifier.
const NATURAL_LANGUAGE_WEIGHT: f64 = 0.5;
/// Ordinary words from which a task reads as a sentence rather than a list of names.
const PROSE_WORDS: usize = 4;

fn lowercase_word(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_lowercase())
}

/// In a sentence, a definition that happens to be spelled like one of its words is weak
/// evidence, not an exact identifier.
fn is_prose(terms: &[crate::Term]) -> bool {
    let words = terms.iter().filter(|term| lowercase_word(&term.text));
    words.count() >= PROSE_WORDS
}

/// Whether the request's language filter admits `path`.
pub(super) fn language_allows(run: &Run<'_>, path: &RelativePath) -> bool {
    run.request
        .language
        .is_none_or(|language| language_for_path(path) == Some(language))
}

/// Evidence from a term-driven channel.
pub(super) fn term_evidence(
    channel: crate::Channel,
    term: &str,
    rank: usize,
    generic: bool,
) -> Evidence {
    let weight = if generic { GENERIC_WEIGHT } else { 1.0 };
    Evidence {
        channel,
        term: Some(term.to_owned()),
        via: None,
        certainty: rhumbly_core::Certainty::Explicit,
        resolution: None,
        rank,
        generic,
        identity: false,
        exact_name: false,
        weight,
    }
}
