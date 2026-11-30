//! The atomic terminal transition and crash recovery of unfinished turns.

use std::time::Duration;

use runner_protocol::envelope::EventHeader;
use runner_protocol::error::Error as ProtocolError;
use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::ids::MessageId;
use runner_protocol::limits::check_event_size;
use runner_protocol::turn_events::{
    TurnCompleted, TurnContext, TurnEndReason, TurnEndState, TurnFailed,
};
use runner_protocol::wire::{Count, MAX_SAFE_INTEGER, PositiveCount, Timestamp, True};
use tokio::sync::watch;

use crate::error::{AgentError, Error};
use crate::filter::OutputFilter;
use crate::services::{FileCheckpoint, TurnFiles};
use crate::state::{Change, OpenTurn, State, ThreadRecord, TurnRecord};

use super::revocation::Bearer;
use super::{Shared, diagnostic};

pub(super) enum End {
    Finished(Option<TurnEndReason>),
    Stopped,
    Failed(Failure),
}

#[derive(Clone, Copy)]
pub(super) enum Failure {
    Agent(AgentError),
    ThreadBusy,
    AgentMismatch,
    InvalidCommand,
    AttachmentMissing,
    Save,
}

impl Failure {
    fn description(self) -> (&'static str, &'static str) {
        match self {
            Self::Agent(AgentError::Failed) => ("agent_failed", "The agent process failed."),
            Self::Agent(AgentError::AnswerDropped) => (
                "answer_dropped",
                "The model answer dropped again after continuing.",
            ),
            Self::Agent(AgentError::ResumeFailed) => (
                "resume_failed",
                "The saved conversation could not be resumed.",
            ),
            Self::Agent(AgentError::Unavailable) => (
                "agent_unavailable",
                "The runner did not offer this agent and login kind.",
            ),
            Self::ThreadBusy => ("thread_busy", "The thread has an unfinished turn."),
            Self::AgentMismatch => ("agent_mismatch", "The thread belongs to a different agent."),
            Self::InvalidCommand => (
                "invalid_command",
                "The runner could not read the turn command.",
            ),
            Self::AttachmentMissing => (
                "attachment_missing",
                "A message attachment is missing or incomplete.",
            ),
            Self::Save => (
                "state_save_failed",
                "The runner could not save the start of the turn.",
            ),
        }
    }
}

impl Shared {
    pub(super) async fn check_end_identity(&self, turn: &TurnContext) -> Result<bool, Error> {
        if self
            .journal
            .inspect(|state| state.end_identity_fits(turn))
            .await?
        {
            return Ok(true);
        }
        self.warn(
            "event_too_large",
            "The turn identity exceeds the terminal event size limit.",
            None,
            None,
        )
        .await?;
        Ok(false)
    }

    pub(super) async fn reject(
        &self,
        turn: TurnContext,
        message: Option<MessageId>,
        failure: Failure,
        credential: Option<Bearer<'_>>,
    ) -> Result<(), Error> {
        if !self.check_end_identity(&turn).await? {
            return Ok(());
        }
        self.revoke_refused_turn(&turn, credential).await;
        let time = self.services.clock.now()?;
        let filter = self.services.filter.clone();
        self.journal
            .edit(move |state| {
                if state.knows_turn(&turn) {
                    return Ok(Change::Skip(()));
                }
                let thread = state
                    .threads
                    .entry(turn.thread_id.clone())
                    .or_insert_with(|| ThreadRecord::new(None, None));
                thread.turns.insert(
                    turn.turn_id.clone(),
                    TurnRecord::Open(OpenTurn {
                        messages: message.into_iter().collect(),
                        ..OpenTurn::default()
                    }),
                );
                state.end(&filter, turn, End::Failed(failure), None, time)?;
                Ok(Change::Save(()))
            })
            .await
    }
    pub(crate) async fn recover(&self) -> Result<(), Error> {
        self.revoke_recovered_turns().await;
        let time = self.services.clock.now()?;
        let filter = self.services.filter.clone();
        self.journal
            .edit(move |state| {
                let turns = state.open_turns();
                if turns.is_empty() {
                    return Ok(Change::Skip(()));
                }
                for turn in turns.into_iter().rev() {
                    state.end(&filter, turn, End::Stopped, None, time)?;
                }
                Ok(Change::Save(()))
            })
            .await
    }

    pub(super) async fn finish(
        &self,
        turn: TurnContext,
        end: End,
        checkpoint: Option<Box<dyn FileCheckpoint>>,
        stop: Option<watch::Receiver<bool>>,
    ) -> Result<(), Error> {
        self.revoke_turn(&turn).await;
        let files = if let Some(checkpoint) = checkpoint
            && !matches!(end, End::Failed(_))
        {
            tokio::select! {
                result = checkpoint.changes() => result.ok(),
                _ = self.services.clock.sleep(Duration::from_secs(10)) => None,
            }
        } else {
            None
        };
        let now = self.services.clock.now()?;
        let filter = self.services.filter.clone();
        self.journal
            .edit(move |state| {
                if state.is_ended(&turn) {
                    return Ok(Change::Skip(()));
                }
                for child in state.descendants(&turn).into_iter().rev() {
                    state.end(&filter, child, End::Stopped, None, now)?;
                }
                let end = if stop.is_some_and(|signal| *signal.borrow()) {
                    End::Stopped
                } else {
                    end
                };
                state.end(&filter, turn, end, files, now)?;
                Ok(Change::Save(()))
            })
            .await
    }
}

impl State {
    pub(crate) fn end_identity_fits(&self, turn: &TurnContext) -> Result<bool, Error> {
        let time = Timestamp::from_millis(MAX_SAFE_INTEGER as i64)?;
        let header = EventHeader {
            stream_id: self.stream_id.clone(),
            event_number: PositiveCount::new(MAX_SAFE_INTEGER)?,
            occurred_at: time,
        };
        let open = OpenTurn {
            started_at: Some(Timestamp::from_millis(0)?),
            ..OpenTurn::default()
        };
        for end in [
            End::Finished(Some(TurnEndReason::BackgroundWorkLimit)),
            End::Failed(Failure::Agent(AgentError::Unavailable)),
        ] {
            let event = Event::Builtin(end.event(turn.clone(), open.clone(), None, time)?);
            match check_event_size(&header, &event) {
                Ok(()) => {}
                Err(ProtocolError::TooLarge { .. }) => return Ok(false),
                Err(error) => return Err(error.into()),
            }
        }
        Ok(true)
    }

    fn end(
        &mut self,
        filter: &OutputFilter,
        turn: TurnContext,
        end: End,
        files: Option<TurnFiles>,
        now: Timestamp,
    ) -> Result<(), Error> {
        let open = match self.turn(&turn) {
            Some(TurnRecord::Open(open)) => open.clone(),
            Some(TurnRecord::Ended(_)) => return Ok(()),
            None => OpenTurn::default(),
        };
        let event = end.event(turn.clone(), open.clone(), files, now)?;
        let mut events = filter.event(Event::Builtin(event))?;
        let terminal = events.pop().ok_or(Error::InvalidState)?;
        for event in events {
            self.append(event, now)?;
        }
        if let Err(error) = self.try_append(terminal, now) {
            if !matches!(error, Error::Protocol(ProtocolError::TooLarge { .. })) {
                return Err(error);
            }
            let minimal = end.event(
                turn.clone(),
                OpenTurn {
                    messages: Vec::new(),
                    ..open.clone()
                },
                None,
                now,
            )?;
            for event in filter.event(Event::Builtin(minimal))? {
                self.try_append(event, now)?;
            }
        }
        self.threads
            .entry(turn.thread_id)
            .or_insert_with(|| ThreadRecord::new(None, None))
            .turns
            .insert(
                turn.turn_id,
                TurnRecord::ended(PositiveCount::new(self.last_event.get())?, open),
            );
        Ok(())
    }
}

impl End {
    fn event(
        &self,
        turn: TurnContext,
        open: OpenTurn,
        files: Option<TurnFiles>,
        now: Timestamp,
    ) -> Result<BuiltinEvent, Error> {
        let duration_ms = Count::new(open.started_at.map_or(0, |start| {
            now.as_millis()
                .saturating_sub(start.as_millis())
                .clamp(0, runner_protocol::wire::MAX_SAFE_INTEGER as i64) as u64
        }))?;
        let (state, end_reason) = match self {
            Self::Finished(reason) => (TurnEndState::Finished, *reason),
            Self::Stopped => (TurnEndState::Stopped, None),
            Self::Failed(failure) => {
                let (code, message) = failure.description();
                return Ok(BuiltinEvent::TurnFailed(TurnFailed {
                    turn,
                    duration_ms,
                    error: diagnostic(code, message)?,
                    user_message_ids: open.messages,
                }));
            }
        };
        let unavailable = files.is_none();
        let (files, omitted_file_count) = files.map_or((Vec::new(), Count::ZERO), |files| {
            (files.files, files.omitted_file_count)
        });
        Ok(BuiltinEvent::TurnCompleted(TurnCompleted {
            turn,
            state,
            duration_ms,
            files,
            omitted_file_count,
            user_message_ids: open.messages,
            files_unavailable: unavailable.then(True::default),
            end_reason,
        }))
    }
}
