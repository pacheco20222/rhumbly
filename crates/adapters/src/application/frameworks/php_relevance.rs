//! Text checks that settle most PHP files without a parse.
//!
//! Each check is a necessary condition for a fact: it may accept a file that yields nothing, but
//! never rejects one that yields a fact.

use super::laravel::RELATIONS;

/// Whether `php::extract` can emit a fact for this source.
pub(super) fn web(source: &[u8]) -> bool {
    contains(source, b"Route")
        || contains(source, b"withRouting")
        || contains(source, b"app") && (contains(source, b"bind") || contains(source, b"singleton"))
}

/// Whether `yii` can emit a fact for this source.
pub(super) fn yii(source: &[u8]) -> bool {
    contains_ignoring_case(source, b"class") && contains_ignoring_case(source, b"action")
}

/// Whether the Laravel adapter can emit a fact for this source. Its models, components and
/// facades all resolve to an `Illuminate` name, except for a class in `App\Models` or one that
/// declares a relation, and for calls of the `view` helper.
pub(super) fn laravel(source: &[u8]) -> bool {
    contains_ignoring_case(source, b"illuminate")
        || contains_ignoring_case(source, br"app\models")
        || RELATIONS
            .iter()
            .any(|relation| contains(source, relation.as_bytes()))
        || calls_view(source)
}

pub(crate) fn contains(source: &[u8], word: &[u8]) -> bool {
    source.windows(word.len()).any(|window| window == word)
}

pub(crate) fn contains_ignoring_case(source: &[u8], word: &[u8]) -> bool {
    source
        .windows(word.len())
        .any(|window| window.eq_ignore_ascii_case(word))
}

/// `view` followed by an argument list. A comment may stand between the two.
fn calls_view(source: &[u8]) -> bool {
    const NAME: &[u8] = b"view";
    source
        .windows(NAME.len())
        .enumerate()
        .filter(|(_, window)| window.eq_ignore_ascii_case(NAME))
        .any(|(start, _)| {
            let named = start
                .checked_sub(1)
                .is_some_and(|before| identifier_byte(source[before]));
            let next = source[start + NAME.len()..]
                .iter()
                .find(|byte| !byte.is_ascii_whitespace());
            !named && matches!(next, Some(b'(' | b'/' | b'#'))
        })
}

fn identifier_byte(byte: u8) -> bool {
    byte == b'_' || byte.is_ascii_alphanumeric() || !byte.is_ascii()
}
