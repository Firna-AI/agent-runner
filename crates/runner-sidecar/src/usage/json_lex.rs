//! Scan JSON scalar tokens and values that exceed the nesting limit.

/// The effect of adding a byte to a scalar token.
pub(super) enum Scan {
    /// The token needs more bytes.
    More,
    /// This byte completes the token.
    End,
    /// The number ended before this byte.
    Delimiter,
    /// The token is malformed.
    Invalid,
}

/// The lexical state of the current scalar token.
pub(super) struct Token(Scalar);

enum Scalar {
    String(Text),
    Number(Number),
    Literal(&'static [u8]),
}

impl Token {
    /// Start scanning a string after its opening quote.
    pub(super) fn string() -> Self {
        Self(Scalar::String(Text::Plain))
    }

    /// Begin a scalar from its first byte.
    pub(super) fn start(byte: u8) -> Option<Self> {
        Some(Self(match byte {
            b'"' => return Some(Self::string()),
            b'n' => Scalar::Literal(b"ull"),
            b't' => Scalar::Literal(b"rue"),
            b'f' => Scalar::Literal(b"alse"),
            b'-' => Scalar::Number(Number::Sign),
            b'0' => Scalar::Number(Number::Zero),
            b'1'..=b'9' => Scalar::Number(Number::Integer),
            _ => return None,
        }))
    }

    /// Scan one byte and report whether the token ended.
    pub(super) fn scan(&mut self, byte: u8) -> Scan {
        match &mut self.0 {
            Scalar::String(text) => text.scan(byte),
            Scalar::Number(number) => number.scan(byte),
            Scalar::Literal(rest) => match rest.split_first() {
                Some((&expected, tail)) if expected == byte => {
                    *rest = tail;
                    if tail.is_empty() {
                        Scan::End
                    } else {
                        Scan::More
                    }
                }
                _ => Scan::Invalid,
            },
        }
    }

    /// A number needs no delimiter when the input ends.
    pub(super) fn complete_at_end(&self) -> bool {
        matches!(self.0, Scalar::Number(number) if number.complete())
    }
}

/// Split a value from a capture already checked by the JSON reader.
pub(super) fn split_value(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    match *bytes.first()? {
        b'{' | b'[' => {
            let mut value = DeepValue::new();
            split_scanned_value(bytes, |byte| value.scan(byte))
        }
        first => {
            let mut token = Token::start(first)?;
            split_scanned_value(bytes, |byte| token.scan(byte))
        }
    }
}

fn split_scanned_value(bytes: &[u8], mut scan: impl FnMut(u8) -> Scan) -> Option<(&[u8], &[u8])> {
    for (offset, &byte) in bytes.iter().enumerate().skip(1) {
        match scan(byte) {
            Scan::End => return Some(bytes.split_at(offset + 1)),
            Scan::Delimiter => return Some(bytes.split_at(offset)),
            Scan::Invalid => return None,
            Scan::More => {}
        }
    }
    None
}

/// Skip a value past the nesting limit using only its bracket count and string state.
pub(super) struct DeepValue {
    brackets: u64,
    text: DeepText,
}

#[derive(Clone, Copy)]
enum DeepText {
    Outside,
    Quoted,
    Escape,
}

impl DeepValue {
    /// Start skipping after the opening bracket.
    pub(super) fn new() -> Self {
        Self {
            brackets: 1,
            text: DeepText::Outside,
        }
    }

    /// Count brackets outside strings until the skipped value closes.
    pub(super) fn scan(&mut self, byte: u8) -> Scan {
        self.text = match (self.text, byte) {
            (DeepText::Outside, b'{' | b'[') => {
                let Some(brackets) = self.brackets.checked_add(1) else {
                    return Scan::Invalid;
                };
                self.brackets = brackets;
                DeepText::Outside
            }
            (DeepText::Outside, b'}' | b']') => {
                self.brackets -= 1;
                if self.brackets == 0 {
                    return Scan::End;
                }
                DeepText::Outside
            }
            (DeepText::Outside, b'"') | (DeepText::Escape, _) => DeepText::Quoted,
            (DeepText::Quoted, b'"') => DeepText::Outside,
            (DeepText::Quoted, b'\\') => DeepText::Escape,
            (text, _) => text,
        };
        Scan::More
    }
}

#[derive(Clone, Copy)]
enum Text {
    Plain,
    Escape,
    Hex(u8),
    Utf8 { remaining: u8, low: u8, high: u8 },
}

impl Text {
    fn scan(&mut self, byte: u8) -> Scan {
        *self = match (*self, byte) {
            (Self::Plain, b'"') => return Scan::End,
            (Self::Plain, b'\\') => Self::Escape,
            (Self::Plain, 0x20..=0x7f) => Self::Plain,
            (Self::Plain, 0xc2..=0xdf) => Self::utf8(1, 0x80, 0xbf),
            (Self::Plain, 0xe0) => Self::utf8(2, 0xa0, 0xbf),
            (Self::Plain, 0xe1..=0xec | 0xee..=0xef) => Self::utf8(2, 0x80, 0xbf),
            (Self::Plain, 0xed) => Self::utf8(2, 0x80, 0x9f),
            (Self::Plain, 0xf0) => Self::utf8(3, 0x90, 0xbf),
            (Self::Plain, 0xf1..=0xf3) => Self::utf8(3, 0x80, 0xbf),
            (Self::Plain, 0xf4) => Self::utf8(3, 0x80, 0x8f),
            (
                Self::Utf8 {
                    remaining,
                    low,
                    high,
                },
                _,
            ) if (low..=high).contains(&byte) => Self::utf8(remaining - 1, 0x80, 0xbf),
            (Self::Escape, b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => Self::Plain,
            (Self::Escape, b'u') => Self::Hex(4),
            (Self::Hex(1), hex) if hex.is_ascii_hexdigit() => Self::Plain,
            (Self::Hex(remaining), hex) if hex.is_ascii_hexdigit() => Self::Hex(remaining - 1),
            _ => return Scan::Invalid,
        };
        Scan::More
    }

    fn utf8(remaining: u8, low: u8, high: u8) -> Self {
        if remaining == 0 {
            Self::Plain
        } else {
            Self::Utf8 {
                remaining,
                low,
                high,
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Number {
    Sign,
    Zero,
    Integer,
    Dot,
    Fraction,
    Exponent,
    ExponentSign,
    ExponentDigits,
}

impl Number {
    fn scan(&mut self, byte: u8) -> Scan {
        *self = match (*self, byte) {
            (Self::Sign, b'0') => Self::Zero,
            (Self::Sign, b'1'..=b'9') | (Self::Integer, b'0'..=b'9') => Self::Integer,
            (Self::Zero | Self::Integer, b'.') => Self::Dot,
            (Self::Dot | Self::Fraction, b'0'..=b'9') => Self::Fraction,
            (Self::Zero | Self::Integer | Self::Fraction, b'e' | b'E') => Self::Exponent,
            (Self::Exponent, b'+' | b'-') => Self::ExponentSign,
            (Self::Exponent | Self::ExponentSign | Self::ExponentDigits, b'0'..=b'9') => {
                Self::ExponentDigits
            }
            _ if self.complete() => return Scan::Delimiter,
            _ => return Scan::Invalid,
        };
        Scan::More
    }

    fn complete(self) -> bool {
        matches!(
            self,
            Self::Zero | Self::Integer | Self::Fraction | Self::ExponentDigits
        )
    }
}
