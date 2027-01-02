//! Word matching and coverage weights.

use rhumbly_store::CallDefinition;
use std::collections::BTreeSet;

use super::MAX_WORDS;

/// Shortest word that also matches as a prefix of another.
const MIN_PREFIX: usize = 4;
/// Shared leading bytes that make two inflections of one word.
const SHARED_STEM: usize = 6;
/// Leading bytes sent to the index to preselect rows.
const NEEDLE_BYTES: usize = 5;
/// What a word is worth by where it is found.
const NAME: f64 = 1.0;
const CONTAINER: f64 = 0.7;
const PATH: f64 = 0.5;
const BODY: f64 = 0.4;
/// Most bytes of a definition read for coverage, and of the comment above it.
const BODY_BYTES: usize = 4_096;
const COMMENT_BYTES: usize = 600;

pub(super) struct Vocabulary {
    words: Vec<String>,
    stems: Vec<String>,
}

/// A row preselected by name, with the weight each word earned from its name and path.
pub(super) struct Candidate<'a> {
    pub(super) definition: &'a CallDefinition,
    fields: Vec<f64>,
    rarity: Vec<f64>,
}

impl Vocabulary {
    pub(super) fn new(words: &[String]) -> Self {
        let mut unique: Vec<String> = Vec::new();
        for word in words {
            let word = singular(&word.to_ascii_lowercase()).to_owned();
            if !word.is_empty() && !unique.contains(&word) && unique.len() < MAX_WORDS {
                unique.push(word);
            }
        }
        let stems = unique
            .iter()
            .map(|word| word[..word.floor_char_boundary(NEEDLE_BYTES)].to_owned())
            .collect();
        Self {
            words: unique,
            stems,
        }
    }

    pub(super) fn stems(&self) -> &[String] {
        &self.stems
    }

    /// Rows with a word in their name or container, best first.
    pub(super) fn shortlist<'a>(&self, rows: &'a [CallDefinition]) -> Vec<Candidate<'a>> {
        let matched: Vec<_> = rows.iter().map(|row| (row, self.fields(row))).collect();
        let rarity: Vec<f64> = (0..self.words.len())
            .map(|word| {
                let seen = matched.iter().filter(|(_, fields)| fields[word] > 0.0);
                rarity(rows.len(), seen.count())
            })
            .collect();
        let mut candidates: Vec<_> = matched
            .into_iter()
            .filter(|(_, fields)| fields.iter().any(|&weight| weight >= CONTAINER))
            .map(|(definition, fields)| Candidate {
                definition,
                fields,
                rarity: rarity.clone(),
            })
            .collect();
        candidates.sort_by(|a, b| total(b).total_cmp(&total(a)));
        candidates
    }

    fn fields(&self, row: &CallDefinition) -> Vec<f64> {
        let symbol = &row.symbol;
        let name = parts(&symbol.name);
        let container = parts(symbol.container.as_deref().unwrap_or_default());
        let path = parts(symbol.path.as_str());
        self.words
            .iter()
            .map(|word| {
                [(&name, NAME), (&container, CONTAINER), (&path, PATH)]
                    .into_iter()
                    .find(|(parts, _)| parts.iter().any(|part| alike(word, part)))
                    .map_or(0.0, |(_, weight)| weight)
            })
            .collect()
    }

    /// Coverage over name, path and bytes, or `None` for fewer than two distinct words.
    pub(super) fn coverage(&self, candidate: &Candidate<'_>, file: &[u8]) -> Option<f64> {
        let range = candidate.definition.symbol.range?;
        let start = usize::try_from(range.start()).ok()?;
        let end = usize::try_from(range.end()).ok()?.min(file.len());
        let from = comment_start(file, start);
        let body = file.get(from..end.min(start.saturating_add(BODY_BYTES)))?;
        let body = parts(&String::from_utf8_lossy(body));
        let mut covered = 0;
        let mut score = 0.0;
        for (index, word) in self.words.iter().enumerate() {
            let mut weight = candidate.fields[index];
            if weight == 0.0 && body.iter().any(|part| alike(word, part)) {
                weight = BODY;
            }
            covered += usize::from(weight > 0.0);
            score += weight * candidate.rarity[index];
        }
        (covered >= 2).then_some(score)
    }
}

fn total(candidate: &Candidate<'_>) -> f64 {
    let weighted = candidate.fields.iter().zip(&candidate.rarity);
    weighted.map(|(field, rarity)| field * rarity).sum()
}

/// Inverse document frequency over the preselected rows.
fn rarity(rows: usize, matching: usize) -> f64 {
    let count = |value: usize| f64::from(u32::try_from(value).unwrap_or(u32::MAX));
    (1.0 + count(rows) / (1.0 + count(matching))).ln()
}

/// Where the comment lines directly above `start` begin.
fn comment_start(file: &[u8], start: usize) -> usize {
    let floor = start.saturating_sub(COMMENT_BYTES);
    let mut from = start.min(file.len());
    while from > floor {
        let line_start = file[..from - 1]
            .iter()
            .rposition(|&byte| byte == b'\n')
            .map_or(0, |at| at + 1);
        let line = file[line_start..from].trim_ascii();
        let comment = [b"//".as_slice(), b"#", b"*", b"/*", b"\"\"\""];
        let blank_tail = line.is_empty() && from == start;
        if !blank_tail && !comment.iter().any(|mark| line.starts_with(mark)) {
            break;
        }
        from = line_start;
    }
    from.max(floor)
}

/// Lowercase words of identifiers and text, split at punctuation and camelCase boundaries.
fn parts(text: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut current = String::new();
    let mut characters = text.chars().peekable();
    let mut lower_before = false;
    while let Some(character) = characters.next() {
        let upper = character.is_ascii_uppercase();
        let next_lower = characters.peek().is_some_and(char::is_ascii_lowercase);
        let boundary = upper && (lower_before || (next_lower && current.len() > 1));
        if (boundary || !character.is_ascii_alphanumeric()) && !current.is_empty() {
            found.insert(singular(&std::mem::take(&mut current)).to_owned());
        }
        if character.is_ascii_alphanumeric() {
            current.push(character.to_ascii_lowercase());
        }
        lower_before = character.is_ascii_lowercase();
    }
    if !current.is_empty() {
        found.insert(singular(&current).to_owned());
    }
    found
}

fn singular(word: &str) -> &str {
    match word.strip_suffix('s') {
        Some(stem) if stem.len() >= 3 && !stem.ends_with('s') => stem,
        _ => word,
    }
}

/// Equal words, a word that extends another (`retry`, `retrying`), or two long words with one
/// stem (`register`, `registration`).
fn alike(word: &str, part: &str) -> bool {
    let shared = word
        .bytes()
        .zip(part.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let prefix = shared == word.len().min(part.len()) && shared >= MIN_PREFIX;
    word == part || prefix || shared >= SHARED_STEM
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_identifiers_into_singular_words() {
        let words = parts("parseHTTPHeaders redirect_middleware.rs");
        let expected = ["header", "http", "middleware", "parse", "redirect", "rs"];
        assert_eq!(words.into_iter().collect::<Vec<_>>(), expected);
    }

    #[test]
    fn matches_inflections_but_not_short_prefixes() {
        assert!(alike("retrying", "retry"));
        assert!(alike("registration", "register"));
        assert!(!alike("the", "then"));
        assert!(!alike("pattern", "path"));
    }

    #[test]
    fn comment_lines_above_a_definition_are_included() {
        let file = b"x\n// says why\nfn a() {}\n";
        assert_eq!(comment_start(file, 14), 2);
        assert_eq!(comment_start(b"fn a() {}", 0), 0);
    }
}
