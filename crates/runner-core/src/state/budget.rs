//! Apply receiver payload budgets to masked events before numbering them.

use std::collections::BTreeSet;
use std::mem;

use runner_protocol::codec::encoded_size;
use runner_protocol::error::{Error as ProtocolError, SizeKind};
use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::limits::{
    MAX_OPTIONAL_REPORT_BYTES, MAX_PORTS, MAX_SKILL_DESCRIPTION_CHARS, MAX_SKILL_NAME_CHARS,
    MAX_SKILLS_PER_AGENT, MAX_TURN_CHANGED_FILES, MAX_TURN_FILES_BYTES,
};
use runner_protocol::optional_reports::{PortsUpdated, Skill, SkillsUpdated};
use runner_protocol::turn_events::TurnCompleted;
use runner_protocol::wire::{Count, MAX_SAFE_INTEGER};

use crate::error::Error;

pub(super) fn bound(event: &mut Event) -> Result<(), Error> {
    match event {
        Event::Builtin(BuiltinEvent::TurnCompleted(end)) => turn_files(end),
        Event::Builtin(BuiltinEvent::PortsUpdated(report)) => ports(report),
        Event::Builtin(BuiltinEvent::SkillsUpdated(report)) => skills(report),
        _ => Ok(()),
    }
}

fn turn_files(end: &mut TurnCompleted) -> Result<(), Error> {
    let mut seen = BTreeSet::new();
    end.files
        .retain(|file| seen.insert((file.root_id.clone(), file.file.path.clone())));
    let mut bytes = 2;
    let mut kept = 0;
    for file in end.files.iter().take(MAX_TURN_CHANGED_FILES) {
        bytes += encoded_size(file)? + usize::from(kept > 0);
        if bytes > MAX_TURN_FILES_BYTES {
            break;
        }
        kept += 1;
    }
    let removed = (end.files.len() - kept) as u64;
    end.files.truncate(kept);
    end.omitted_file_count = Count::new(
        end.omitted_file_count
            .get()
            .saturating_add(removed)
            .min(MAX_SAFE_INTEGER),
    )?;
    Ok(())
}

fn ports(report: &mut PortsUpdated) -> Result<(), Error> {
    report.ports.sort_by_key(|port| port.port);
    report.ports.dedup_by_key(|port| port.port);
    report.ports.truncate(MAX_PORTS);
    let labels: Vec<_> = report
        .ports
        .iter_mut()
        .map(|port| (port.name.take(), port.folder.take()))
        .collect();
    let mut available = available_bytes(BuiltinEvent::PortsUpdated(report.clone()))?;
    for (port, (name, folder)) in report.ports.iter_mut().zip(labels) {
        if reserve(&mut available, encoded_size(&folder)?.saturating_sub(4)) {
            port.folder = folder;
        }
        if reserve(&mut available, encoded_size(&name)?.saturating_sub(4)) {
            port.name = name;
        }
    }
    Ok(())
}

fn skills(report: &mut SkillsUpdated) -> Result<(), Error> {
    for skills in [&mut report.claude, &mut report.codex] {
        skills.retain(valid_skill_name);
        skills.sort_by(|left, right| left.name.cmp(&right.name));
        skills.dedup_by(|left, right| left.name == right.name);
        skills.truncate(MAX_SKILLS_PER_AGENT);
    }
    let descriptions: Vec<_> = report
        .claude
        .iter_mut()
        .chain(&mut report.codex)
        .map(|skill| mem::take(&mut skill.description))
        .collect();
    let mut available = available_bytes(BuiltinEvent::SkillsUpdated(report.clone()))?;
    for (skill, description) in report
        .claude
        .iter_mut()
        .chain(&mut report.codex)
        .zip(descriptions)
    {
        if description.chars().count() <= MAX_SKILL_DESCRIPTION_CHARS
            && reserve(&mut available, encoded_size(&description)? - 2)
        {
            skill.description = description;
        }
    }
    Ok(())
}

fn valid_skill_name(skill: &Skill) -> bool {
    skill.name.chars().count() <= MAX_SKILL_NAME_CHARS
        && !skill
            .name
            .chars()
            .any(|char| char.is_whitespace() || char.is_control())
}

fn available_bytes(report: BuiltinEvent) -> Result<usize, Error> {
    let size = encoded_size(&report)?;
    MAX_OPTIONAL_REPORT_BYTES.checked_sub(size).ok_or(
        ProtocolError::TooLarge {
            kind: SizeKind::OptionalReport,
            size,
            limit: MAX_OPTIONAL_REPORT_BYTES,
        }
        .into(),
    )
}

fn reserve(available: &mut usize, bytes: usize) -> bool {
    if let Some(remaining) = available.checked_sub(bytes) {
        *available = remaining;
        true
    } else {
        false
    }
}
