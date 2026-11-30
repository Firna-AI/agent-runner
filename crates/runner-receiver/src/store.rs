//! Atomic receipt storage and reusable runner state transitions.

use std::collections::{BTreeMap, BTreeSet};

use async_trait::async_trait;
use runner_protocol::envelope::EventEnvelope;
use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::files::reports::ReportRefresh;
use runner_protocol::ids::{NoticeId, RunnerId, StreamId, ThreadId};
use runner_protocol::refusals::{RefusalMarker, RefusalReason};
use runner_protocol::turn_events::TurnContext;
use runner_protocol::wire::{Count, PositiveCount, True};
use serde::{Deserialize, Serialize};

use crate::command::{CommandPreparation, ThreadCommand};
use crate::delivery::{EventDelivery, StoredEvent, StoredReceipt};
use crate::error::StoreError;
use crate::event_hints::EventHints;
use crate::incoming::{IncomingEvent, Payload};
use crate::reports::Reports;
use crate::tool_parts::ToolAssembly;
use crate::turns::{ChildThreads, TurnStatus, Turns};

/// Storage owned by the backend. All operations are scoped to an authenticated runner.
#[cfg_attr(test, unimock::unimock(api = StoreMock))]
#[async_trait]
pub trait RunnerStore: Send + Sync {
    /// Load a consistent view of the cursor and pending repairs for this stream.
    async fn load_stream(
        &self,
        runner: &RunnerId,
        stream: &StreamId,
    ) -> Result<StreamPosition, StoreError>;

    /// Check that the target is writable and its turn has no stored end.
    /// Register a new turn identity if needed, and preserve existing turn state.
    /// Return the command's note IDs that already have a committed read receipt
    /// for this runner and thread, including receipts from earlier streams.
    /// Calls for different threads must be able to proceed independently.
    /// A Stop can prepare while an earlier command for the same thread is pending.
    async fn prepare_command(
        &self,
        runner: &RunnerId,
        stream: &StreamId,
        command: &ThreadCommand,
    ) -> Result<CommandPreparation, StoreError>;

    /// Atomically apply an incoming event against the current cursor and state.
    /// Persist any new receipt and all of its state changes in one transaction.
    /// Return `Stored` only after that transaction commits. Concurrent calls for
    /// one runner must observe each other's changes, including command registrations.
    async fn store_event(
        &self,
        runner: &RunnerId,
        event: IncomingEvent,
    ) -> Result<StoreOutcome, StoreError>;
}

/// The durable position of one runner stream.
#[derive(Default)]
pub struct StreamPosition {
    /// The highest position stored without a gap, or `None` for a new stream.
    pub confirmed_through: Option<PositiveCount>,
    /// Open repairs, retaining their original command IDs for reconnects.
    pub pending_repairs: Vec<ReportRefresh>,
}

impl StreamPosition {
    pub(crate) fn cursor(&self) -> Result<Count, StoreError> {
        as_cursor(self.confirmed_through)
    }
}

/// Result of checking and storing one numbered event.
pub enum StoreOutcome {
    /// The event was already committed. Confirm the current cursor again.
    Duplicate(Count),
    /// The event was beyond the next position. Close at this cursor.
    Gap(Count),
    /// A new receipt was committed along with its cursor and state changes.
    Stored {
        /// The durable record at the committed position.
        receipt: Box<StoredReceipt>,
        /// A repair command opened by this refusal, if any.
        repair: Option<ReportRefresh>,
    },
}

/// Operational state for one runner, separate from its receipt history.
/// Stores can persist this state and use its transitions inside a transaction.
#[derive(Default, Serialize, Deserialize)]
pub struct RunnerState {
    turns: Turns,
    streams: BTreeMap<StreamId, StreamState>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    read_notices: BTreeMap<ThreadId, BTreeSet<NoticeId>>,
}

#[derive(Default, Serialize, Deserialize)]
struct StreamState {
    cursor: Option<PositiveCount>,
    children: ChildThreads,
    reports: Reports,
    tool: Option<ToolAssembly>,
}

impl RunnerState {
    /// Read the stream position for a welcome.
    pub fn position(&self, stream: &StreamId) -> StreamPosition {
        self.streams
            .get(stream)
            .map_or_else(StreamPosition::default, |state| StreamPosition {
                confirmed_through: state.cursor,
                pending_repairs: state.reports.pending(),
            })
    }

    /// Register the turn identity and look up any note IDs with committed receipts.
    pub fn prepare_command(
        &mut self,
        stream: &StreamId,
        command: &ThreadCommand,
    ) -> CommandPreparation {
        if self
            .streams
            .get(stream)
            .is_some_and(|state| state.children.contains_key(&command.thread_id))
        {
            return CommandPreparation::ReadOnlyThread;
        }
        if let Some(turn) = &command.register_turn {
            let status = self
                .turns
                .entry(command.thread_id.clone())
                .or_default()
                .entry(turn.clone())
                .or_insert(TurnStatus::Sent);
            if *status == TurnStatus::Ended {
                return CommandPreparation::TurnEnded;
            }
        }
        let read_notice_ids = self
            .read_notices
            .get(&command.thread_id)
            .map(|read| {
                command
                    .notice_ids
                    .iter()
                    .filter(|id| read.contains(*id))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        CommandPreparation::Ready { read_notice_ids }
    }

    /// Look up a backend turn or a subagent turn in the given stream.
    pub fn turn_status(&self, stream: &StreamId, turn: &TurnContext) -> Option<TurnStatus> {
        self.streams
            .get(stream)
            .and_then(|state| state.children.get(&turn.thread_id))
            .or_else(|| self.turns.get(&turn.thread_id))
            .and_then(|turns| turns.get(&turn.turn_id))
            .copied()
    }

    /// Apply one event against the latest state. Persist the changed state
    /// and the returned receipt together before confirming a `Stored` outcome.
    pub fn apply(&mut self, incoming: IncomingEvent) -> Result<StoreOutcome, StoreError> {
        let IncomingEvent {
            stream_id,
            event_number,
            payload,
        } = incoming;
        let state = self.streams.entry(stream_id.clone()).or_default();
        let cursor = as_cursor(state.cursor)?;
        if event_number.get() <= cursor.get() {
            return Ok(StoreOutcome::Duplicate(cursor));
        }
        if event_number.get() != cursor.get() + 1 {
            return Ok(StoreOutcome::Gap(cursor));
        }

        let (hints, reason) = match payload {
            Payload::Event(envelope) => {
                let hints = EventHints::from_event(&envelope.event);
                match state.accept_event(&mut self.turns, *envelope) {
                    Ok(delivery) => {
                        if let Some(EventDelivery {
                            event: StoredEvent::Builtin(event),
                            ..
                        }) = &delivery
                            && let BuiltinEvent::NoticeRead(read) = &event.event
                        {
                            self.read_notices
                                .entry(read.turn.thread_id.clone())
                                .or_default()
                                .extend(read.notice_ids.iter().cloned());
                        }
                        return Ok(state.commit(stream_id, event_number, delivery, None));
                    }
                    Err(reason) => (hints, reason),
                }
            }
            Payload::Refused(hints, reason) => (hints, reason),
        };
        let (delivery, repair) =
            state.refuse(&mut self.turns, &stream_id, event_number, hints, reason)?;
        Ok(state.commit(stream_id, event_number, Some(delivery), repair))
    }
}

impl StreamState {
    fn accept_event(
        &mut self,
        turns: &mut Turns,
        envelope: EventEnvelope,
    ) -> Result<Option<EventDelivery>, RefusalReason> {
        let EventEnvelope { header, event } = envelope;
        let (event, ended_turn) = match event {
            Event::Extension(event) => {
                self.tool = None;
                (
                    StoredEvent::Extension(EventEnvelope { header, event }),
                    None,
                )
            }
            Event::Builtin(event) => {
                let ended = self.children.accept(turns, &event)?;
                self.reports.accept(&event)?;
                let event = if let BuiltinEvent::ToolDetailPart(part) = event {
                    let Some(update) = ToolAssembly::accept(&mut self.tool, part)? else {
                        return Ok(None);
                    };
                    BuiltinEvent::ToolUpdated(update)
                } else {
                    self.tool = None;
                    event
                };
                (StoredEvent::Builtin(EventEnvelope { header, event }), ended)
            }
        };
        Ok(Some(EventDelivery { event, ended_turn }))
    }

    fn refuse(
        &mut self,
        turns: &mut Turns,
        stream: &StreamId,
        number: PositiveCount,
        hints: EventHints,
        reason: RefusalReason,
    ) -> Result<(EventDelivery, Option<ReportRefresh>), StoreError> {
        let (repair, failed) = self.reports.refuse(hints.report, stream, number)?;
        self.tool = None;
        let ended_turn = hints
            .ended_turn
            .filter(|turn| self.children.end(turns, turn));
        let marker = RefusalMarker {
            stream_id: stream.clone(),
            event_number: number,
            event_type: hints.event_type.to_owned(),
            reason,
            repair_failed: failed.then(True::default),
        };
        Ok((
            EventDelivery {
                event: StoredEvent::Refused(marker),
                ended_turn,
            },
            repair,
        ))
    }

    fn commit(
        &mut self,
        stream_id: StreamId,
        event_number: PositiveCount,
        delivery: Option<EventDelivery>,
        repair: Option<ReportRefresh>,
    ) -> StoreOutcome {
        self.cursor = Some(event_number);
        StoreOutcome::Stored {
            receipt: Box::new(StoredReceipt {
                stream_id,
                event_number,
                delivery,
            }),
            repair,
        }
    }
}

pub(crate) fn as_cursor(number: Option<PositiveCount>) -> Result<Count, StoreError> {
    Count::new(number.map_or(0, PositiveCount::get)).or(Err(StoreError))
}
