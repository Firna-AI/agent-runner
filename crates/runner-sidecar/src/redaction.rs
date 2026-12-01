//! Mask provider credentials in allowed headers and streaming error bodies.

use std::ops::Range;

use aho_corasick::{AhoCorasick, MatchKind};
use axum::body::{Body, BodyDataStream, Bytes};
use axum::http::HeaderValue;
use futures_util::{StreamExt as _, stream};

use crate::login_record::Access;
use crate::logins::ModelLogin;
use crate::refusal::Refusal;

const REPLACEMENT: &[u8] = b"[redacted]";

pub(crate) struct Mask {
    matches: AhoCorasick,
    header_patterns: Vec<String>,
    replacement: &'static [u8],
}

impl Mask {
    pub(crate) fn new(login: &ModelLogin, access: &Access<'_>) -> Result<Self, Refusal> {
        let mut patterns = vec![access.value().to_owned()];
        if let Some(refresh) = access.refresh_value() {
            patterns.push(refresh.to_owned());
        }
        if let Some(upstream) = &login.upstream {
            patterns.push(upstream.origin().ascii_serialization());
        }
        let header_patterns = patterns
            .iter()
            .map(|pattern| pattern.to_ascii_lowercase())
            .collect();
        let has_brackets = patterns.iter().any(|pattern| pattern.contains(['[', ']']));
        let matches = AhoCorasick::builder()
            .match_kind(MatchKind::LeftmostLongest)
            .build(patterns)
            .or(Err(Refusal::Upstream))?;
        let replacement = if has_brackets || matches.is_match(REPLACEMENT) {
            b" "
        } else {
            REPLACEMENT
        };
        Ok(Self {
            matches,
            header_patterns,
            replacement,
        })
    }

    pub(crate) fn permits_header_name(&self, name: &str) -> bool {
        !self
            .header_patterns
            .iter()
            .any(|pattern| name.contains(pattern))
    }

    pub(crate) fn header(&self, value: &HeaderValue) -> Option<HeaderValue> {
        let raw = value.as_bytes();
        if !raw.contains(&b'\\') && !self.matches.is_match(raw) {
            return Some(value.clone());
        }
        let (output, _) = self.consume_view(raw, true);
        HeaderValue::from_bytes(&output).ok()
    }

    pub(crate) fn body(self, body: Body) -> Body {
        let input = MaskedBody {
            input: body.into_data_stream(),
            tail: Vec::new(),
            mask: self,
        };
        Body::from_stream(stream::try_unfold(input, MaskedBody::next))
    }

    fn consume(&self, bytes: &[u8], through: usize) -> (Vec<u8>, usize) {
        self.replace(
            bytes,
            through,
            self.matches.find_iter(bytes).map(|found| found.range()),
        )
    }

    fn consume_view(&self, bytes: &[u8], eof: bool) -> (Vec<u8>, usize) {
        let retained = if eof {
            0
        } else {
            self.matches.max_pattern_len() - 1
        };
        if !bytes.contains(&b'\\') {
            return self.consume(bytes, bytes.len().saturating_sub(retained));
        }
        let decoded = Escapes::read(bytes, eof);
        let through = decoded.offsets[decoded.bytes.len().saturating_sub(retained)];
        let original = self
            .matches
            .find_iter(bytes)
            .take_while(|found| found.start() < through)
            .map(|found| decoded.complete_span(found.range()));
        let escaped = self
            .matches
            .find_iter(&decoded.bytes)
            .map(|found| decoded.offsets[found.start()]..decoded.offsets[found.end()]);
        let mut matches: Vec<_> = original
            .chain(escaped)
            .filter(|found| found.start < through)
            .collect();
        matches.sort_unstable_by_key(|found| found.start);
        self.replace(bytes, through, matches)
    }

    fn replace(
        &self,
        bytes: &[u8],
        through: usize,
        matches: impl IntoIterator<Item = Range<usize>>,
    ) -> (Vec<u8>, usize) {
        let mut output = Vec::with_capacity(through);
        let mut cursor = 0;
        for found in matches
            .into_iter()
            .take_while(|found| found.start < through)
        {
            if found.start >= cursor {
                output.extend_from_slice(&bytes[cursor..found.start]);
                output.extend_from_slice(self.replacement);
            }
            cursor = cursor.max(found.end);
        }
        let consumed = cursor.max(through);
        output.extend_from_slice(&bytes[cursor..consumed]);
        (output, consumed)
    }
}

struct MaskedBody {
    input: BodyDataStream,
    tail: Vec<u8>,
    mask: Mask,
}

impl MaskedBody {
    async fn next(mut self) -> Result<Option<(Bytes, Self)>, axum::Error> {
        loop {
            let eof = match self.input.next().await {
                Some(chunk) => {
                    self.tail.extend_from_slice(&chunk?);
                    false
                }
                None if self.tail.is_empty() => return Ok(None),
                None => true,
            };
            let (output, consumed) = self.mask.consume_view(&self.tail, eof);
            self.tail.drain(..consumed);
            if !output.is_empty() {
                return Ok(Some((Bytes::from(output), self)));
            }
        }
    }
}

/// A search view over JSON escaping, with offsets into the original bytes.
struct Escapes {
    bytes: Vec<u8>,
    offsets: Vec<usize>,
}

impl Escapes {
    fn read(source: &[u8], eof: bool) -> Self {
        let mut view = Self {
            bytes: Vec::new(),
            offsets: vec![0],
        };
        let mut index = 0;
        while let Some(&byte) = source.get(index) {
            if byte == b'\\' {
                let width = if source.get(index + 1) == Some(&b'u') {
                    6
                } else {
                    2
                };
                match source.get(index..index + width) {
                    Some(raw) => {
                        if let Some(decoded) = escape(raw) {
                            index += width;
                            view.push(decoded, index);
                            continue;
                        }
                    }
                    None if !eof => break,
                    None => {}
                }
            }
            index += 1;
            view.push(byte, index);
        }
        view
    }

    fn push(&mut self, byte: u8, end: usize) {
        self.bytes.push(byte);
        self.offsets.push(end);
    }

    fn complete_span(&self, found: Range<usize>) -> Range<usize> {
        let start = self
            .offsets
            .partition_point(|&offset| offset <= found.start)
            - 1;
        let end = self.offsets.partition_point(|&offset| offset < found.end);
        self.offsets[start]..self.offsets[end]
    }
}

fn escape(raw: &[u8]) -> Option<u8> {
    match raw {
        [b'\\', value @ (b'"' | b'\\' | b'/')] => Some(*value),
        [b'\\', b'u', b'0', b'0', high, low] => {
            let high = (*high as char).to_digit(16)? as u8;
            let low = (*low as char).to_digit(16)? as u8;
            Some(high * 16 + low)
        }
        _ => None,
    }
}
