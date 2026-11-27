//! Mask the longest credential match and hold incomplete streamed suffixes.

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
            if pattern.fragments && seed.is_some_and(|seed| !pattern.value.contains(seed)) {
                if text.starts_with(&pattern.value) {
                    self.longest = self.longest.max(pattern.value.len());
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

pub(super) fn filter(
    text: &str,
    final_text: bool,
    patterns: &[Pattern],
    prefixes: &[String],
) -> (String, String) {
    if patterns.is_empty() {
        return (text.to_owned(), String::new());
    }
    let mut output = String::new();
    let mut rest = text;
    while let Some(character) = rest.chars().next() {
        let mut matches = Matches::default();
        matches.known(rest, final_text, patterns);
        if rest.len() == text.len() {
            matches.continued(rest, final_text, patterns, prefixes);
        }
        if matches.incomplete {
            return (output, rest.to_owned());
        }
        let used = if rest.starts_with(MARKER) && matches.longest <= MARKER.len() {
            output.push_str(MARKER);
            MARKER.len()
        } else if matches.longest != 0 {
            output.push_str(MARKER);
            matches.longest
        } else {
            output.push(character);
            character.len_utf8()
        };
        rest = &rest[used..];
    }
    (output, String::new())
}
