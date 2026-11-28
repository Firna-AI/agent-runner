//! Find named skill invocations outside Markdown code.

use std::collections::{BTreeMap, BTreeSet};

use pulldown_cmark::{Event, Parser, Tag};
use runner_core::file_service::CodexSkillInput;
use runner_core::protocol::limits::MAX_SKILLS_PER_AGENT;

use super::local::Entry;

pub(super) fn inputs(message: &str, entries: &[Entry]) -> Vec<CodexSkillInput> {
    let mut known = BTreeMap::new();
    for entry in entries.iter().take(MAX_SKILLS_PER_AGENT) {
        known
            .entry(entry.skill.name.as_str())
            .or_insert(&entry.path);
    }
    let mut found = Vec::new();
    let mut invoked = BTreeSet::new();
    let mut code = Parser::new(message)
        .into_offset_iter()
        .filter_map(|(event, range)| {
            matches!(event, Event::Code(_) | Event::Start(Tag::CodeBlock(_))).then_some(range)
        })
        .peekable();
    let mut boundary = true;
    let mut offset = 0;
    while let Some(ch) = message[offset..].chars().next() {
        if let Some(range) = code.next_if(|range| range.start <= offset) {
            offset = offset.max(range.end);
            boundary = message[..offset].ends_with(char::is_whitespace);
            continue;
        }
        if ch == '/' && boundary {
            let rest = &message[offset + 1..];
            let name = rest
                .split_once(char::is_whitespace)
                .map_or(rest, |(name, _)| name);
            if let Some(path) = known.get(name) {
                if invoked.insert(name) {
                    found.push(CodexSkillInput {
                        name: name.to_owned(),
                        path: (*path).clone(),
                    });
                }
                offset += name.len() + 1;
                boundary = false;
                continue;
            }
        }
        boundary = ch.is_whitespace();
        offset += ch.len_utf8();
    }
    found
}
