//! Lightweight PHP class and `extends` clause scanner for cross-file inheritance checks.

pub(super) struct ClassDeclaration {
    pub(super) offset: usize,
    pub(super) name: String,
    pub(super) base: Option<String>,
}

/// Extracts class names and bases while skipping comments and string literals.
/// Declaration lookahead only reads the adjacent token or trivia. The main
/// cursor consumes those bytes on success and crosses them at most once again
/// when the lookahead does not match.
pub(super) fn scan_php_classes(source: &[u8]) -> Vec<ClassDeclaration> {
    let mut classes = Vec::new();
    let mut index = 0;
    let length = source.len();
    while index < length {
        index = skip_whitespace_and_comments(source, index);
        if index >= length {
            break;
        }
        match source[index] {
            b'\'' | b'"' => index = skip_quoted(source, index),
            byte if is_identifier_start(byte) => {
                let start = index;
                while index < length && is_identifier_byte(source[index]) {
                    index += 1;
                }
                if source[start..index].eq_ignore_ascii_case(b"class")
                    && let Some((declaration, next_index)) =
                        read_class_declaration(source, start, index)
                {
                    classes.push(declaration);
                    index = next_index;
                }
            }
            _ => index += 1,
        }
    }
    classes
}

fn read_class_declaration(
    source: &[u8],
    keyword_start: usize,
    after_class_keyword: usize,
) -> Option<(ClassDeclaration, usize)> {
    // Ignore `Foo::class` (preceded by `::`).
    let previous = skip_whitespace_backward(source, keyword_start);
    if previous >= 2 && &source[previous - 2..previous] == b"::" {
        return None;
    }
    let name_start = skip_whitespace_and_comments(source, after_class_keyword);
    let (name, after_name) = read_identifier(source, name_start)?;
    let mut index = skip_whitespace_and_comments(source, after_name);
    let mut base_class = None;
    if let Some((keyword, after_keyword)) = read_identifier(source, index)
        && keyword.eq_ignore_ascii_case("extends")
    {
        index = skip_whitespace_and_comments(source, after_keyword);
        if let Some((parent, after_parent)) = read_qualified_name(source, index) {
            base_class = Some(parent);
            index = after_parent;
        }
    }
    Some((
        ClassDeclaration {
            offset: keyword_start,
            name,
            base: base_class,
        },
        index,
    ))
}

fn skip_whitespace_and_comments(source: &[u8], mut index: usize) -> usize {
    let length = source.len();
    loop {
        while index < length && source[index].is_ascii_whitespace() {
            index += 1;
        }
        if index + 1 < length && source[index] == b'/' && source[index + 1] == b'/' {
            index = skip_to_newline(source, index + 2);
            continue;
        }
        if index < length && source[index] == b'#' {
            if index + 1 < length && source[index + 1] == b'[' {
                return index;
            }
            index = skip_to_newline(source, index + 1);
            continue;
        }
        if index + 1 < length && source[index] == b'/' && source[index + 1] == b'*' {
            index += 2;
            while index + 1 < length && !(source[index] == b'*' && source[index + 1] == b'/') {
                index += 1;
            }
            index = (index + 2).min(length);
            continue;
        }
        return index;
    }
}

fn skip_to_newline(source: &[u8], mut index: usize) -> usize {
    while index < source.len() && source[index] != b'\n' {
        index += 1;
    }
    index
}

fn skip_whitespace_backward(source: &[u8], mut index: usize) -> usize {
    while index > 0 && source[index - 1].is_ascii_whitespace() {
        index -= 1;
    }
    index
}

fn skip_quoted(source: &[u8], start: usize) -> usize {
    let quote = source[start];
    let mut index = start + 1;
    while index < source.len() {
        if source[index] == b'\\' {
            index += 2;
            continue;
        }
        if source[index] == quote {
            return index + 1;
        }
        index += 1;
    }
    source.len()
}

fn read_identifier(source: &[u8], start: usize) -> Option<(String, usize)> {
    if start >= source.len() || !is_identifier_start(source[start]) {
        return None;
    }
    let mut index = start + 1;
    while index < source.len() && is_identifier_byte(source[index]) {
        index += 1;
    }
    let identifier = std::str::from_utf8(&source[start..index]).ok()?;
    Some((identifier.to_owned(), index))
}

fn read_qualified_name(source: &[u8], start: usize) -> Option<(String, usize)> {
    let mut index = start;
    while index < source.len() && (is_identifier_byte(source[index]) || source[index] == b'\\') {
        index += 1;
    }
    if index == start {
        return None;
    }
    let qualified = std::str::from_utf8(&source[start..index]).ok()?;
    Some((qualified.to_owned(), index))
}

fn is_identifier_start(byte: u8) -> bool {
    byte == b'_' || byte.is_ascii_alphabetic() || !byte.is_ascii()
}

fn is_identifier_byte(byte: u8) -> bool {
    byte == b'_' || byte.is_ascii_alphanumeric() || !byte.is_ascii()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn arbitrary_bytes_preserve_order_and_source_offsets(
            input in prop::collection::vec(any::<u8>(), 0..4096),
            gap in prop::collection::vec(prop::sample::select(vec![b' ', b'\t', b'\n']), 0..4096),
        ) {
            let mut source = input.clone();
            source.extend_from_slice(b"\nclass /* comment */ ");
            source.extend_from_slice(&gap);
            source.extend_from_slice(b"Controller extends \\CController {}");
            for bytes in [&input, &source] {
                let classes = scan_php_classes(bytes);
                prop_assert!(classes.windows(2).all(|pair| pair[0].offset < pair[1].offset));
                for class in classes {
                    prop_assert!(bytes.get(class.offset..class.offset + 5)
                        .is_some_and(|word| word.eq_ignore_ascii_case(b"class")));
                    prop_assert!(!class.name.is_empty());
                }
            }
        }
    }
}
