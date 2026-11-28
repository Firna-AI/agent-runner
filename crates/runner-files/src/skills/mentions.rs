//! Find named skill invocations outside backtick code spans.

use std::collections::{BTreeMap, BTreeSet};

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
    let mut code = 0;
    let mut boundary = true;
    let mut offset = 0;
    while let Some(ch) = message[offset..].chars().next() {
        if ch == '`' {
            let count = message[offset..]
                .bytes()
                .take_while(|byte| *byte == b'`')
                .count();
            if code == 0 {
                code = count;
            } else if code == count {
                code = 0;
            }
            offset += count;
            boundary = false;
            continue;
        }
        if ch == '/' && boundary && code == 0 {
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
