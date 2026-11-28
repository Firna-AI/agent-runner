//! JSON string handling for input from agent processes.

use std::borrow::Cow;

/// Replace lone UTF-16 surrogate escapes in JSON strings with U+FFFD.
///
/// Valid pairs and other bytes keep their original spelling. The caller
/// still needs to decode the JSON.
pub fn repair_lone_surrogates(bytes: &[u8]) -> Cow<'_, [u8]> {
    let mut repaired = Cow::Borrowed(bytes);
    let mut cursor = 0;
    let mut in_string = false;
    while let Some(&byte) = bytes.get(cursor) {
        cursor += match byte {
            b'"' => {
                in_string = !in_string;
                1
            }
            b'\\' if in_string => match surrogate(&bytes[cursor..]) {
                Some(Surrogate::High)
                    if matches!(surrogate(&bytes[cursor + 6..]), Some(Surrogate::Low)) =>
                {
                    12
                }
                Some(_) => {
                    repaired.to_mut()[cursor..cursor + 6].copy_from_slice(b"\\ufffd");
                    6
                }
                None => 2,
            },
            _ => 1,
        };
    }
    repaired
}

enum Surrogate {
    High,
    Low,
}

fn surrogate(escape: &[u8]) -> Option<Surrogate> {
    let [b'\\', b'u', b'd' | b'D', range, a, b, ..] = escape else {
        return None;
    };
    if !a.is_ascii_hexdigit() || !b.is_ascii_hexdigit() {
        return None;
    }
    match range.to_ascii_lowercase() {
        b'8' | b'9' | b'a' | b'b' => Some(Surrogate::High),
        b'c'..=b'f' => Some(Surrogate::Low),
        _ => None,
    }
}
