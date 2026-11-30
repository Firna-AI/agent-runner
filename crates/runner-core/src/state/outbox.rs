//! Number, confirm, and rotate durable event streams.

use std::mem;

use runner_protocol::envelope::{EventEnvelope, EventHeader};
use runner_protocol::error::Error as ProtocolError;
use runner_protocol::events::{BuiltinEvent, Event, RunnerWarning};
use runner_protocol::ids::{DiagnosticCode, StreamId};
use runner_protocol::limits::check_event_size;
use runner_protocol::tool_details::prepare_tool_update;
use runner_protocol::turn_events::Diagnostic;
use runner_protocol::wire::{Count, PositiveCount, Timestamp};
use uuid::Uuid;

use crate::error::Error;

use super::budget::bound;
use super::guards::PendingGuards;
use super::journal::{Change, Journal};
use super::records::State;

impl Journal {
    pub(crate) async fn withhold(&self, header: EventHeader) -> Result<EventEnvelope, Error> {
        self.edit(move |state| {
            if state.stream_id != header.stream_id {
                return Err(Error::Disconnected);
            }
            let offset = header
                .event_number
                .get()
                .checked_sub(state.confirmed.get() + 1)
                .and_then(|offset| usize::try_from(offset).ok())
                .ok_or(Error::InvalidState)?;
            let event = state.outbox.get_mut(offset).ok_or(Error::InvalidState)?;
            event.event = warning(
                "event_withheld",
                "An event belonged to a feature the backend declined.",
            )?;
            Ok(Change::Save(event.clone()))
        })
        .await
    }

    pub(crate) async fn welcome(
        &self,
        stream: StreamId,
        through: Count,
        time: Timestamp,
    ) -> Result<bool, Error> {
        let pending = self.pending_guards();
        self.reconcile(move |state| {
            if state.stream_id != stream {
                return Err(Error::Welcome);
            }
            if through < state.confirmed || through > state.last_event {
                if through > state.last_event {
                    state.confirm(state.last_event, &pending)?;
                }
                state.rotate(
                    StreamId::new(Uuid::new_v4().to_string())?,
                    time,
                    through < state.confirmed,
                )?;
                return Ok(Change::Save(true));
            }
            if state.confirm(through, &pending)? {
                Ok(Change::Save(false))
            } else {
                Ok(Change::Skip(false))
            }
        })
        .await
    }

    /// Validate the full confirmation and retire the events this connection sent.
    pub(crate) async fn confirm(
        &self,
        stream: StreamId,
        requested: Count,
        sent: Count,
    ) -> Result<(), Error> {
        let pending = self.pending_guards();
        self.edit(move |state| {
            if state.stream_id != stream || requested > state.last_event {
                return Err(Error::Confirm);
            }
            if state.confirm(requested.min(sent), &pending)? {
                Ok(Change::Save(()))
            } else {
                Ok(Change::Skip(()))
            }
        })
        .await
    }
}

impl State {
    fn rotate(&mut self, stream_id: StreamId, time: Timestamp, carry: bool) -> Result<(), Error> {
        let pending = mem::take(&mut self.outbox);
        if !carry {
            self.reports.clear();
        }
        let old_confirmed = self.confirmed;
        self.stream_id = stream_id;
        self.last_event = Count::ZERO;
        self.confirmed = Count::ZERO;
        self.announce_open_children(time, &pending)?;
        self.renumber_guards(old_confirmed, self.last_event)?;
        let mut number = self.last_event.get();
        for mut event in pending {
            number += 1;
            event.header.stream_id = self.stream_id.clone();
            event.header.event_number = PositiveCount::new(number)?;
            self.outbox.push_back(event);
        }
        self.last_event = Count::new(number)?;
        Ok(())
    }

    fn confirm(&mut self, through: Count, pending: &PendingGuards) -> Result<bool, Error> {
        if through > self.last_event {
            return Err(Error::Confirm);
        }
        if through <= self.confirmed {
            return Ok(false);
        }
        let count =
            usize::try_from(through.get() - self.confirmed.get()).or(Err(Error::InvalidState))?;
        self.outbox.drain(..count);
        self.confirmed = through;
        let guards = pending.0.lock().or(Err(Error::Task))?.clone();
        self.prune_guards(through, &guards);
        Ok(true)
    }

    pub(crate) fn append(&mut self, event: Event, time: Timestamp) -> Result<(), Error> {
        self.append_or_warn(event, time)?;
        Ok(())
    }

    /// Record an event or its size warning. Report whether the event was recorded.
    pub(crate) fn append_or_warn(&mut self, event: Event, time: Timestamp) -> Result<bool, Error> {
        match self.try_append(event, time) {
            Ok(()) => Ok(true),
            Err(Error::Protocol(ProtocolError::TooLarge { .. })) => {
                self.append_size_warning(time)?;
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    pub(super) fn append_size_warning(&mut self, time: Timestamp) -> Result<(), Error> {
        self.try_append(
            warning(
                "event_too_large",
                "An event exceeded the protocol size limit.",
            )?,
            time,
        )
    }

    pub(crate) fn try_append(&mut self, mut event: Event, time: Timestamp) -> Result<(), Error> {
        bound(&mut event)?;
        let mut header = EventHeader {
            stream_id: self.stream_id.clone(),
            event_number: PositiveCount::new(self.last_event.get() + 1)?,
            occurred_at: time,
        };
        let events = match event {
            Event::Builtin(BuiltinEvent::ToolUpdated(update)) => {
                prepare_tool_update(&header, update)?
            }
            event => {
                check_event_size(&header, &event)?;
                vec![event]
            }
        };
        let last = Count::new(self.last_event.get() + events.len() as u64)?;
        let mut events = events.into_iter().peekable();
        while let Some(event) = events.next() {
            self.outbox.push_back(EventEnvelope {
                header: header.clone(),
                event,
            });
            if events.peek().is_some() {
                header.event_number = header.event_number.next()?;
            }
        }
        self.last_event = last;
        Ok(())
    }
}

fn warning(code: &str, message: &str) -> Result<Event, Error> {
    Ok(Event::Builtin(BuiltinEvent::RunnerWarning(RunnerWarning {
        diagnostic: Diagnostic {
            code: DiagnosticCode::new(code)?,
            message: message.to_owned(),
        },
        thread_id: None,
        turn_id: None,
        command_id: None,
    })))
}
