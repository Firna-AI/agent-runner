//! Mask event display fields while preserving wire identities and operational paths.

use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::extensions::ExtensionEvent;
use runner_protocol::files::reports::{ChangedFile, SnapshotReport, TreeChange, TreeEntry};
use runner_protocol::sensitive::JsonObject;
use serde_json::Value;

use crate::error::Error;

pub(super) fn clean(event: &mut Event, mask: &dyn Fn(&str) -> String) -> Result<(), Error> {
    let Event::Builtin(event) = event else {
        if let Event::Extension(event) = event {
            let source = Value::Object(event.fields().fields().clone());
            if let Value::Object(fields) = opaque(source, mask, false) {
                *event = ExtensionEvent::new(event.message_type.clone(), JsonObject::new(fields)?)?;
            }
        }
        return Ok(());
    };
    match event {
        BuiltinEvent::SecretRequest(event) => {
            if mask(&event.command) != event.command
                || event
                    .names
                    .iter()
                    .any(|name| mask(name.as_str()) != name.as_str())
            {
                return Err(Error::Identity);
            }
            event.reason = event.reason.as_deref().map(mask);
        }
        BuiltinEvent::ToolCall(event) => {
            if mask(event.name.as_str()) != event.name.as_str() {
                return Err(Error::Identity);
            }
            event.input = object(std::mem::take(&mut event.input), mask)?;
        }
        BuiltinEvent::ToolUpdated(event) => {
            event.tool.name = mask(&event.tool.name);
            event.tool.target = mask(&event.tool.target);
            event.tool.detail = event.tool.detail.as_deref().map(mask);
        }
        BuiltinEvent::TurnStarted(event) => event.choice.model = mask(&event.choice.model),
        BuiltinEvent::TurnFailed(event) => event.error.message = mask(&event.error.message),
        BuiltinEvent::TurnCompleted(event) => {
            for entry in &mut event.files {
                changed(&mut entry.file, mask);
            }
        }
        BuiltinEvent::ThreadStarted(event) => {
            event.description = event.description.as_deref().map(mask)
        }
        BuiltinEvent::RunnerWarning(event) => {
            event.diagnostic.message = mask(&event.diagnostic.message)
        }
        BuiltinEvent::FileSnapshot(event) => snapshot(&mut event.report, mask),
        BuiltinEvent::FilesChanged(event) => {
            for change in &mut event.changes {
                match change {
                    TreeChange::Upsert { entry } => tree_entry(entry, mask),
                    TreeChange::Remove { path, display_path } => label(path, display_path, mask),
                    TreeChange::Move {
                        previous_path,
                        previous_display_path,
                        entry,
                    } => {
                        label(previous_path, previous_display_path, mask);
                        tree_entry(entry, mask);
                    }
                }
            }
        }
        BuiltinEvent::PortsUpdated(event) => {
            for port in &mut event.ports {
                port.name = port.name.as_deref().map(mask);
                if let Some(folder) = &mut port.folder {
                    folder.path = mask(&folder.path);
                }
            }
        }
        BuiltinEvent::SkillsUpdated(event) => {
            for skills in [&mut event.claude, &mut event.codex] {
                skills.retain_mut(|skill| {
                    skill.description = mask(&skill.description);
                    mask(&skill.name) == skill.name
                });
            }
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn snapshot(report: &mut SnapshotReport, mask: &dyn Fn(&str) -> String) {
    match report {
        SnapshotReport::Tree(tree) => tree
            .entries
            .iter_mut()
            .for_each(|entry| tree_entry(entry, mask)),
        SnapshotReport::Changes(changes) => {
            if let Some(base) = &changes.base_branch {
                label(base, &mut changes.display_base_branch, mask);
            }
            changes
                .files
                .iter_mut()
                .for_each(|file| changed(&mut file.file, mask));
        }
    }
}

fn label(original: &str, display: &mut Option<String>, mask: &dyn Fn(&str) -> String) {
    let source = display
        .as_deref()
        .filter(|value| !value.is_empty())
        .unwrap_or(original);
    let masked = mask(source);
    if masked != original || display.is_some() {
        *display = Some(masked);
    }
}

fn tree_entry(entry: &mut TreeEntry, mask: &dyn Fn(&str) -> String) {
    label(&entry.path, &mut entry.display_path, mask);
    entry.name = mask(&entry.name);
}

fn changed(file: &mut ChangedFile, mask: &dyn Fn(&str) -> String) {
    label(&file.path, &mut file.display_path, mask);
    if let Some(previous) = &file.previous_path {
        label(previous, &mut file.previous_display_path, mask);
    }
}

pub(super) fn object(
    input: JsonObject,
    mask: &dyn Fn(&str) -> String,
) -> Result<JsonObject, Error> {
    Ok(JsonObject::new(
        input
            .fields()
            .clone()
            .into_iter()
            .map(|(name, value)| (mask(&name), opaque(value, mask, true)))
            .collect(),
    )?)
}

fn opaque(value: Value, mask: &dyn Fn(&str) -> String, mask_scalars: bool) -> Value {
    match value {
        Value::String(value) => Value::String(mask(&value)),
        Value::Array(values) => Value::Array(
            values
                .into_iter()
                .map(|value| opaque(value, mask, mask_scalars))
                .collect(),
        ),
        Value::Object(fields) => Value::Object(
            fields
                .into_iter()
                .map(|(name, value)| (mask(&name), opaque(value, mask, mask_scalars)))
                .collect(),
        ),
        scalar if mask_scalars => {
            let text = scalar.to_string();
            let filtered = mask(&text);
            if filtered == text {
                scalar
            } else {
                Value::String(filtered)
            }
        }
        scalar => scalar,
    }
}
