//! The bounded set of fields used to refuse an event without retaining its payload.

use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::files::reports::{RefreshReport, SnapshotReport};
use runner_protocol::turn_events::TurnContext;
use runner_protocol::wire::PositiveCount;
use serde::Deserialize;
use serde_json::value::RawValue;

pub(crate) struct EventHints {
    pub(crate) event_type: &'static str,
    pub(crate) ended_turn: Option<TurnContext>,
    pub(crate) report: Option<ReportHint>,
}

pub(crate) struct ReportHint {
    pub(crate) target: RefreshReport,
    pub(crate) source: ReportSource,
}

pub(crate) enum ReportSource {
    Snapshot {
        revision: Option<PositiveCount>,
        part_number: Option<PositiveCount>,
    },
    Delta(Option<PositiveCount>),
    Optional,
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
    part_number: Option<&'a RawValue>,
}

impl EventHints {
    pub(crate) fn from_event(event: &Event) -> Self {
        let Event::Builtin(event) = event else {
            return Self::unknown();
        };
        let mut hints = Self {
            event_type: event_name(event),
            ..Self::unknown()
        };
        match event {
            BuiltinEvent::TurnCompleted(end) => hints.ended_turn = Some(end.turn.clone()),
            BuiltinEvent::TurnFailed(end) => hints.ended_turn = Some(end.turn.clone()),
            BuiltinEvent::FileSnapshot(snapshot) => {
                let root_id = snapshot.part.root_id.clone();
                let target = match snapshot.report {
                    SnapshotReport::Tree(_) => RefreshReport::Tree { root_id },
                    SnapshotReport::Changes(_) => RefreshReport::Changes { root_id },
                };
                hints.report = Some(ReportHint {
                    target,
                    source: ReportSource::Snapshot {
                        revision: Some(snapshot.part.revision),
                        part_number: Some(snapshot.part.part_number),
                    },
                });
            }
            BuiltinEvent::FilesChanged(delta) => {
                hints.report = Some(ReportHint {
                    target: RefreshReport::Tree {
                        root_id: delta.root_id.clone(),
                    },
                    source: ReportSource::Delta(Some(delta.revision)),
                });
            }
            BuiltinEvent::PortsUpdated(_) => {
                hints.report = Some(ReportHint::optional(RefreshReport::Ports))
            }
            BuiltinEvent::SkillsUpdated(_) => {
                hints.report = Some(ReportHint::optional(RefreshReport::Skills))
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
        let event_type = known_type(name.as_deref().unwrap_or_default());
        let ended_turn = match event_type {
            "turn.completed" | "turn.failed" => wire.turn(),
            _ => None,
        };
        Self {
            event_type,
            ended_turn,
            report: wire.report(event_type),
        }
    }

    fn unknown() -> Self {
        Self {
            event_type: "unknown",
            ended_turn: None,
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

    fn report(&self, event_type: &str) -> Option<ReportHint> {
        let revision = read_field(self.revision);
        let (target, source) = match event_type {
            "files.snapshot" => {
                let root_id = read_field(self.root_id)?;
                let target = match read_field(self.report)? {
                    FileKind::Tree => RefreshReport::Tree { root_id },
                    FileKind::Changes => RefreshReport::Changes { root_id },
                };
                (
                    target,
                    ReportSource::Snapshot {
                        revision,
                        part_number: read_field(self.part_number),
                    },
                )
            }
            "files.changed" => (
                RefreshReport::Tree {
                    root_id: read_field(self.root_id)?,
                },
                ReportSource::Delta(revision),
            ),
            "ports.updated" => return Some(ReportHint::optional(RefreshReport::Ports)),
            "skills.updated" => return Some(ReportHint::optional(RefreshReport::Skills)),
            _ => return None,
        };
        Some(ReportHint { target, source })
    }
}

impl ReportHint {
    fn optional(target: RefreshReport) -> Self {
        Self {
            target,
            source: ReportSource::Optional,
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

macro_rules! event_names {
    ($( $variant:ident $(($binding:pat))? => $wire:literal, )+) => {
        fn event_name(event: &BuiltinEvent) -> &'static str {
            match event {
                $(BuiltinEvent::$variant $(($binding))? => marker_type($wire),)+
            }
        }

        fn known_type(event_type: &str) -> &'static str {
            match event_type {
                $($wire => marker_type($wire),)+
                _ => "unknown",
            }
        }
    };
}

fn marker_type(wire: &'static str) -> &'static str {
    match wire {
        "tool.detail.part" => "tool.updated",
        _ => wire,
    }
}

event_names! {
    TurnStarted(_) => "turn.started",
    TurnThinking(_) => "turn.thinking",
    AssistantDelta(_) => "assistant.delta",
    AssistantCompleted(_) => "assistant.completed",
    ToolUpdated(_) => "tool.updated",
    ToolDetailPart(_) => "tool.detail.part",
    TurnCompleted(_) => "turn.completed",
    TurnFailed(_) => "turn.failed",
    ThreadStarted(_) => "thread.started",
    NoticeRead(_) => "notice.read",
    FileSnapshot(_) => "files.snapshot",
    FilesChanged(_) => "files.changed",
    FilesUnavailable(_) => "files.unavailable",
    StatsUpdated(_) => "stats.updated",
    SecretRequest(_) => "secret.request",
    ToolCall(_) => "tool.call",
    PortsUpdated(_) => "ports.updated",
    SkillsUpdated(_) => "skills.updated",
    RunnerReady => "runner.ready",
    RunnerWarning(_) => "runner.warning",
}
