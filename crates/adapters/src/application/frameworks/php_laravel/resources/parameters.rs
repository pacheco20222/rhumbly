//! Literal parameter overrides and conservative singularization for Laravel resources.

use super::{HashMap, MAX_FACT_TEXT_BYTES, Node, children, php, text};

pub(in crate::application::frameworks::php_laravel) fn insert_parameter(
    map: &mut HashMap<String, String>,
    key: &str,
    value: &str,
) -> Result<(), ()> {
    if key.len() > MAX_FACT_TEXT_BYTES || value.len() > MAX_FACT_TEXT_BYTES {
        return Err(());
    }
    map.insert(key.to_owned(), value.to_owned());
    Ok(())
}

pub(in crate::application::frameworks::php_laravel) fn parse_parameters_array(
    node: Node<'_>,
    source: &[u8],
    map: &mut HashMap<String, String>,
) -> Result<bool, ()> {
    if node.kind() != "array_creation_expression" {
        return Ok(false);
    }
    for element in children(node) {
        if element.kind() != "array_element_initializer" {
            continue;
        }
        let mut parts = children(element);
        let (Some(key_node), Some(value_node)) = (parts.next(), parts.next()) else {
            return Ok(false);
        };
        let (Some(key), Some(val)) = (
            php::literal(key_node, source),
            php::literal(value_node, source),
        ) else {
            return Ok(false);
        };
        insert_parameter(map, key, val)?;
    }
    Ok(true)
}

pub(in crate::application::frameworks::php_laravel) fn parse_bool_literal(
    node: Node<'_>,
    source: &[u8],
) -> Option<bool> {
    let raw = text(node, source)?;
    if raw.eq_ignore_ascii_case("true") {
        Some(true)
    } else if raw.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

pub(super) fn certain_singular_parameter(segment: &str) -> Option<String> {
    let underscored = segment.replace('-', "_");
    let (prefix, last_word) = match underscored.rsplit_once('_') {
        Some((head, tail)) => (Some(head), tail),
        None => (None, underscored.as_str()),
    };
    let singular = certain_singular_word(last_word)?;
    Some(match prefix {
        Some(head) => format!("{head}_{singular}"),
        None => singular.to_owned(),
    })
}

/// Strips a final `s` only when English / Inflector singularization is unambiguous.
fn certain_singular_word(word: &str) -> Option<&str> {
    const UNCOUNTABLE_OR_IRREGULAR: &[&str] = &[
        "news",
        "means",
        "corps",
        "headquarters",
        "scissors",
        "trousers",
        "clothes",
        "goods",
        "odds",
        "thanks",
        "series",
        "species",
        "chassis",
        "debris",
        "statistics",
        "physics",
        "mathematics",
        "economics",
        "politics",
        "ethics",
        "athletics",
        "acoustics",
        "linguistics",
        "chaos",
        "cosmos",
        "ethos",
        "pathos",
        "kudos",
        "thermos",
        "asbestos",
        "rhinoceros",
        "indices",
        "matrices",
        "vertices",
        "appendices",
        "vortices",
        "codices",
        "apices",
        "helices",
        "cortices",
    ];
    if word.len() < 3 || !word.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let lower = word.to_ascii_lowercase();
    if !lower.ends_with('s') || UNCOUNTABLE_OR_IRREGULAR.contains(&lower.as_str()) {
        return None;
    }
    let bytes = lower.as_bytes();
    let before_s = bytes[bytes.len() - 2];
    let ok = match before_s {
        // Consonant before `s`, excluding s, x, z, h, y.
        b'b' | b'c' | b'd' | b'f' | b'g' | b'j' | b'k' | b'l' | b'm' | b'n' | b'p' | b'q'
        | b'r' | b't' | b'v' | b'w' => true,
        // Vowel + `y` + `s` (`keys`, `days`, `surveys`).
        b'y' => matches!(bytes[bytes.len() - 3], b'a' | b'e' | b'o' | b'u'),
        // `<letter>os` (`photos`, `videos`, `repos`), excluding `oes`.
        b'o' => bytes[bytes.len() - 3] != b'e',
        // `<allowed>es` (`profiles`, `routes`, `pages`), excluding `ies`, `ses`, `xes`, `zes`,
        // `ves`, `oes`, `ches`, `shes`, and Latin `-ices` above.
        b'e' => {
            let prev = bytes[bytes.len() - 3];
            !matches!(prev, b'i' | b's' | b'x' | b'z' | b'v' | b'o' | b'h' | b'a')
        }
        _ => false,
    };
    ok.then(|| &word[..word.len() - 1])
}
