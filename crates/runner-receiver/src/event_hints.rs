//! The bounded set of fields used to refuse an event without retaining its payload.

use runner_protocol::events::{BuiltinEvent, BuiltinEventKind, Event};
use runner_protocol::files::reports::{RefreshReport, SnapshotReport};
use runner_protocol::ids::{CommandId, ThreadId};
use runner_protocol::turn_events::TurnContext;
use runner_protocol::wire::PositiveCount;
use serde::Deserialize;
use serde_json::value::RawValue;

pub(crate) struct EventHints {
    pub(crate) event_type: &'static str,
    pub(crate) ended_turn: Option<TurnContext>,
    pub(crate) note_thread: Option<ThreadId>,
    pub(crate) report: Option<ReportHint>,
}

pub(crate) struct ReportHint {
    pub(crate) target: RefreshReport,
    pub(crate) source: ReportSource,
    pub(crate) refresh_command_id: Option<CommandId>,
}

pub(crate) enum ReportSource {
    Snapshot(Option<PositiveCount>),
    Other,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum FileKind {
    Tree,
    Changes,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireHints<'a> {
    #[serde(rename = "type", borrow)]
    event_type: Option<&'a RawValue>,
    #[serde(borrow)]
    thread_id: Option<&'a RawValue>,
    #[serde(borrow)]
    turn_id: Option<&'a RawValue>,
    #[serde(borrow)]
    root_id: Option<&'a RawValue>,
    #[serde(borrow)]
    report: Option<&'a RawValue>,
    #[serde(borrow)]
    revision: Option<&'a RawValue>,
    #[serde(borrow)]
    refresh_command_id: Option<&'a RawValue>,
}

impl EventHints {
    pub(crate) fn from_event(event: &Event) -> Self {
        let Event::Builtin(event) = event else {
            return Self::unknown();
        };
        let mut hints = Self {
            event_type: marker_type(event.kind()),
            ..Self::unknown()
        };
        match event {
            BuiltinEvent::TurnCompleted(end) => hints.ended_turn = Some(end.turn.clone()),
            BuiltinEvent::TurnFailed(end) => hints.ended_turn = Some(end.turn.clone()),
            BuiltinEvent::NoticeRead(read) => hints.note_thread = Some(read.turn.thread_id.clone()),
            BuiltinEvent::FileSnapshot(snapshot) => {
                let root_id = snapshot.part.root_id.clone();
                let target = match snapshot.report {
                    SnapshotReport::Tree(_) => RefreshReport::Tree { root_id },
                    SnapshotReport::Changes(_) => RefreshReport::Changes { root_id },
                };
                hints.report = Some(ReportHint {
                    target,
                    source: ReportSource::Snapshot(Some(snapshot.part.revision)),
                    refresh_command_id: snapshot.refresh_command_id.clone(),
                });
            }
            BuiltinEvent::FilesChanged(delta) => {
                hints.report = Some(ReportHint {
                    target: RefreshReport::Tree {
                        root_id: delta.root_id.clone(),
                    },
                    source: ReportSource::Other,
                    refresh_command_id: None,
                });
            }
            BuiltinEvent::PortsUpdated(ports) => {
                hints.report = Some(ReportHint::optional(
                    RefreshReport::Ports,
                    ports.refresh_command_id.clone(),
                ))
            }
            BuiltinEvent::SkillsUpdated(skills) => {
                hints.report = Some(ReportHint::optional(
                    RefreshReport::Skills,
                    skills.refresh_command_id.clone(),
                ))
            }
            _ => {}
        }
        hints
    }

    pub(crate) fn from_wire(event: Option<&RawValue>) -> Self {
        let Some(wire) = event.and_then(|raw| read_object::<WireHints<'_>>(raw.get().as_bytes()))
        else {
            return Self::unknown();
        };
        let name: Option<String> = read_field(wire.event_type);
        let Some(kind) = name.as_deref().and_then(BuiltinEventKind::from_tag) else {
            return Self::unknown();
        };
        let ended_turn = match kind {
            BuiltinEventKind::TurnCompleted | BuiltinEventKind::TurnFailed => wire.turn(),
            _ => None,
        };
        Self {
            event_type: marker_type(kind),
            ended_turn,
            note_thread: match kind {
                BuiltinEventKind::NoticeRead => read_field(wire.thread_id),
                _ => None,
            },
            report: wire.report(kind),
        }
    }

    fn unknown() -> Self {
        Self {
            event_type: "unknown",
            ended_turn: None,
            note_thread: None,
            report: None,
        }
    }
}

impl WireHints<'_> {
    fn turn(&self) -> Option<TurnContext> {
        Some(TurnContext {
            thread_id: read_field(self.thread_id)?,
            turn_id: read_field(self.turn_id)?,
        })
    }

    fn report(&self, kind: BuiltinEventKind) -> Option<ReportHint> {
        let refresh_command_id = read_field(self.refresh_command_id);
        let (target, source) = match kind {
            BuiltinEventKind::FileSnapshot => {
                let root_id = read_field(self.root_id)?;
                let target = match read_field(self.report)? {
                    FileKind::Tree => RefreshReport::Tree { root_id },
                    FileKind::Changes => RefreshReport::Changes { root_id },
                };
                (target, ReportSource::Snapshot(read_field(self.revision)))
            }
            BuiltinEventKind::FilesChanged => {
                return Some(ReportHint::optional(
                    RefreshReport::Tree {
                        root_id: read_field(self.root_id)?,
                    },
                    None,
                ));
            }
            BuiltinEventKind::PortsUpdated => {
                return Some(ReportHint::optional(
                    RefreshReport::Ports,
                    refresh_command_id,
                ));
            }
            BuiltinEventKind::SkillsUpdated => {
                return Some(ReportHint::optional(
                    RefreshReport::Skills,
                    refresh_command_id,
                ));
            }
            _ => return None,
        };
        Some(ReportHint {
            target,
            source,
            refresh_command_id,
        })
    }
}

impl ReportHint {
    fn optional(target: RefreshReport, refresh_command_id: Option<CommandId>) -> Self {
        Self {
            target,
            source: ReportSource::Other,
            refresh_command_id,
        }
    }
}

pub(crate) fn read_object<'a, T: Deserialize<'a>>(bytes: &'a [u8]) -> Option<T> {
    if bytes
        .iter()
        .copied()
        .find(|byte| !byte.is_ascii_whitespace())
        == Some(b'{')
    {
        serde_json::from_slice(bytes).ok()
    } else {
        None
    }
}

fn read_field<'a, T: Deserialize<'a>>(raw: Option<&'a RawValue>) -> Option<T> {
    serde_json::from_str(raw?.get()).ok()
}

fn marker_type(kind: BuiltinEventKind) -> &'static str {
    match kind {
        BuiltinEventKind::ToolDetailPart => BuiltinEventKind::ToolUpdated.as_str(),
        _ => kind.as_str(),
    }
}
