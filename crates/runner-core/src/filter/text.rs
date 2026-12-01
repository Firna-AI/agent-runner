//! Merge overlapping credential matches and hold incomplete streamed suffixes.

use std::ops::Range;

const MARKER: &str = "[redacted]";
const MIN_FRAGMENT: usize = 21;

pub(super) struct Pattern {
    pub(super) value: String,
    pub(super) fragments: bool,
}

struct Candidate<'a> {
    text: &'a str,
    minimum: usize,
}

impl Pattern {
    fn candidates(&self) -> impl Iterator<Item = Candidate<'_>> {
        let count = self.value.chars().count();
        self.value
            .char_indices()
            .enumerate()
            .take_while(move |(offset, _)| {
                *offset == 0 || (self.fragments && count - offset >= MIN_FRAGMENT)
            })
            .map(move |(_, (byte, _))| Candidate {
                text: &self.value[byte..],
                minimum: if self.fragments {
                    count.min(MIN_FRAGMENT)
                } else {
                    count
                },
            })
    }
}

#[derive(Default)]
struct Matches {
    longest: usize,
    incomplete: bool,
}

impl Matches {
    fn consider(&mut self, text: &str, candidate: Candidate<'_>, final_text: bool) {
        let (mut bytes, mut chars) = (0, 0);
        for (left, right) in text.chars().zip(candidate.text.chars()) {
            if left != right {
                break;
            }
            bytes += left.len_utf8();
            chars += 1;
        }
        if !final_text && bytes == text.len() && bytes < candidate.text.len() {
            self.incomplete = true;
        }
        if bytes != 0 && chars >= candidate.minimum {
            self.longest = self.longest.max(bytes);
        }
    }

    fn known(&mut self, text: &str, final_text: bool, patterns: &[Pattern]) {
        let seed = text
            .char_indices()
            .nth(MIN_FRAGMENT - 1)
            .map(|(byte, character)| &text[..byte + character.len_utf8()]);
        for pattern in patterns {
            if !pattern.fragments || seed.is_some_and(|seed| !pattern.value.contains(seed)) {
                if text.starts_with(&pattern.value) {
                    self.longest = self.longest.max(pattern.value.len());
                } else if !final_text && pattern.value.starts_with(text) {
                    self.incomplete = true;
                }
            } else {
                for candidate in pattern.candidates() {
                    self.consider(text, candidate, final_text);
                }
            }
        }
    }

    fn continued(
        &mut self,
        text: &str,
        final_text: bool,
        patterns: &[Pattern],
        prefixes: &[String],
    ) {
        for prefix in prefixes {
            for (byte, _) in prefix.char_indices() {
                let prefix = &prefix[byte..];
                let consumed = prefix.chars().count();
                for pattern in patterns {
                    for candidate in pattern.candidates() {
                        if let Some(rest) = candidate
                            .text
                            .strip_prefix(prefix)
                            .filter(|rest| !rest.is_empty())
                        {
                            self.consider(
                                text,
                                Candidate {
                                    text: rest,
                                    minimum: candidate.minimum.saturating_sub(consumed),
                                },
                                final_text,
                            );
                        }
                    }
                }
            }
        }
    }
}

pub(super) struct Masked {
    pub(super) shown: String,
    pub(super) held: String,
    /// Leading bytes of the held suffix covered by an emitted marker.
    pub(super) held_mask: usize,
    pub(super) matched: bool,
}

struct Span {
    range: Range<usize>,
    emitted: bool,
}

impl Span {
    fn render(&self, text: &str, output: &mut String, written: usize) {
        output.push_str(&text[written..self.range.start]);
        if !self.emitted {
            output.push_str(MARKER);
        }
    }
}

pub(super) fn field(text: &str, patterns: &[Pattern]) -> Masked {
    filter(text, true, patterns, &[], 0)
}

pub(super) fn match_ranges(
    text: &str,
    patterns: &[Pattern],
    offset: usize,
    ranges: &mut Vec<Range<usize>>,
) {
    if patterns.is_empty() {
        return;
    }
    for (start, _) in text.char_indices() {
        let rest = &text[start..];
        let mut matches = Matches::default();
        matches.known(rest, true, patterns);
        let marker_bytes = if rest.starts_with(MARKER) {
            MARKER.len()
        } else {
            0
        };
        let length = matches.longest.max(marker_bytes);
        if length == 0 {
            continue;
        }
        let start = offset + start;
        let end = start + length;
        if let Some(active) = ranges.last_mut()
            && start < active.end
        {
            active.end = active.end.max(end);
        } else {
            ranges.push(start..end);
        }
    }
}

pub(super) fn filter(
    text: &str,
    final_text: bool,
    patterns: &[Pattern],
    prefixes: &[String],
    held_mask: usize,
) -> Masked {
    if patterns.is_empty() {
        return Masked {
            shown: text.to_owned(),
            held: String::new(),
            held_mask: 0,
            matched: false,
        };
    }
    let mut shown = String::new();
    let mut written = 0;
    let mut span = (held_mask != 0).then_some(Span {
        range: 0..held_mask,
        emitted: true,
    });
    let mut matched = false;
    for (start, _) in text.char_indices() {
        if span
            .as_ref()
            .is_some_and(|active| start >= active.range.end)
            && let Some(active) = span.take()
        {
            active.render(text, &mut shown, written);
            written = active.range.end;
        }
        let rest = &text[start..];
        let mut matches = Matches::default();
        matches.known(rest, final_text, patterns);
        if start == 0 {
            matches.continued(rest, final_text, patterns, prefixes);
        }
        matched |= matches.longest != 0;
        let marker_bytes = if rest.starts_with(MARKER) {
            MARKER.len()
        } else {
            0
        };
        let length = matches.longest.max(marker_bytes);
        if length != 0 {
            let end = start + length;
            if let Some(active) = &mut span {
                active.range.end = active.range.end.max(end);
            } else {
                span = Some(Span {
                    range: start..end,
                    emitted: false,
                });
            }
        }
        if matches.incomplete
            || (!final_text && rest.len() < MARKER.len() && MARKER.starts_with(rest))
        {
            let held_mask = if let Some(active) = span {
                active.render(text, &mut shown, written);
                active.range.end - start
            } else {
                shown.push_str(&text[written..start]);
                0
            };
            return Masked {
                shown,
                held: rest.to_owned(),
                held_mask,
                matched,
            };
        }
    }
    if let Some(active) = span {
        active.render(text, &mut shown, written);
        written = active.range.end;
    }
    shown.push_str(&text[written..]);
    Masked {
        shown,
        held: String::new(),
        held_mask: 0,
        matched,
    }
}

/// Find the tail of released text that a late chunk could complete.
pub(super) fn released_suffix<'a>(text: &'a str, patterns: &[Pattern]) -> &'a str {
    let longest = patterns
        .iter()
        .map(|pattern| pattern.value.len())
        .max()
        .unwrap_or(0);
    let start = text.ceil_char_boundary(text.len().saturating_sub(longest.saturating_sub(1)));
    for (offset, _) in text[start..].char_indices() {
        let suffix = &text[start + offset..];
        let mut matches = Matches::default();
        matches.known(suffix, false, patterns);
        if matches.incomplete {
            return suffix;
        }
    }
    ""
}
