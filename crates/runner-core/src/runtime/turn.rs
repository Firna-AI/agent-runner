//! One cancellable driver session for an accepted turn.

use std::collections::BTreeSet;
use std::future::Future;
use std::sync::Arc;

use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::ids::{MessageId, NoticeId};
use runner_protocol::tool_details::ToolUpdated;
use runner_protocol::turn_events::{AssistantCompleted, AssistantDelta, TurnContext, TurnStarted};
use runner_protocol::turns::AgentChoice;
use tokio::sync::{mpsc, watch};

use crate::agent::{AgentEvent, AgentSession, AgentStart, ReplyOutput};
use crate::error::{AgentError, Error};
use crate::link::Negotiated;
use crate::services::ExtensionStart;
use crate::state::Change;

use super::Shared;
use super::child::Children;
use super::end::{End, Failure};
use super::steering::{Inputs, Steering};

pub(super) struct TurnWorker {
    pub(super) shared: Arc<Shared>,
    pub(super) request: AgentStart,
    pub(super) read: BTreeSet<NoticeId>,
    pub(super) negotiated: Arc<Negotiated>,
    pub(super) stop: watch::Receiver<bool>,
    pub(super) commands: mpsc::UnboundedReceiver<Steering>,
}

impl TurnWorker {
    pub(super) async fn run(mut self) -> Result<(), Error> {
        let turn = self.request.turn.clone();
        let choice = self.request.choice.clone();
        let filter = &self.shared.services.filter;
        self.request
            .initial
            .notices
            .retain(|note| filter.identity(note.id.as_str()).is_ok());
        let inputs = Inputs::new(self.read, &mut self.request.initial);
        let start = ExtensionStart {
            turn: turn.clone(),
            choice: choice.clone(),
        };
        let checkpoint = match until_stopped(&self.stop, async {
            let checkpoint = self
                .shared
                .services
                .files
                .checkpoint(&self.shared.settings.roots, &turn)
                .await
                .ok()
                .flatten();
            self.shared.agent_start(&self.negotiated, &start).await?;
            Ok::<_, Error>(checkpoint)
        })
        .await
        {
            Some(result) => result?,
            None => return self.shared.finish(turn, End::Stopped, None).await,
        };

        let session = match until_stopped(
            &self.stop,
            self.shared.services.driver.start(self.request),
        )
        .await
        {
            Some(Ok(session)) => session,
            Some(Err(error)) => {
                return self
                    .shared
                    .finish(turn, End::Failed(Failure::Agent(error)), None)
                    .await;
            }
            None => return self.shared.finish(turn, End::Stopped, None).await,
        };
        let mut running = Running {
            shared: self.shared,
            turn: turn.clone(),
            inputs,
            children: Children::default(),
            commands: self.commands,
            stop: self.stop,
        };
        let started = running.started(choice).await;
        let result = match started {
            Ok(()) => running.run(&*session).await,
            Err(error) => Err(error),
        };
        let notes = session.close().await;
        let end = match result {
            Err(Error::Identity) => End::Failed(Failure::Agent(AgentError::Failed)),
            result => result?,
        };
        running
            .inputs
            .receipt(&running.shared, &turn, notes)
            .await?;
        let end = if *running.stop.borrow() {
            End::Stopped
        } else {
            end
        };
        running.shared.finish(turn, end, checkpoint).await
    }
}

struct Running {
    shared: Arc<Shared>,
    turn: TurnContext,
    inputs: Inputs,
    children: Children,
    commands: mpsc::UnboundedReceiver<Steering>,
    stop: watch::Receiver<bool>,
}

impl Running {
    async fn started(&self, choice: AgentChoice) -> Result<(), Error> {
        let turn = self.turn.clone();
        let time = self.shared.services.clock.now()?;
        let event = Event::Builtin(BuiltinEvent::TurnStarted(TurnStarted {
            turn: turn.clone(),
            choice,
            message_ids: self.inputs.messages.clone(),
            started_at: time,
        }));
        let events = self.shared.services.filter.event(event)?;
        self.shared
            .journal
            .edit(move |state| {
                state
                    .open_turn_mut(&turn)
                    .ok_or(Error::InvalidState)?
                    .started_at = Some(time);
                for event in events {
                    state.append(event, time)?;
                }
                Ok(Change::Save(()))
            })
            .await
    }

    async fn run(&mut self, session: &dyn AgentSession) -> Result<End, Error> {
        loop {
            let mut stop = self.stop.clone();
            let end = tokio::select! {
                biased;
                _ = stopped(&mut stop) => Some(End::Stopped),
                command = self.commands.recv() => match command {
                    Some(command) => self.inputs.steer(&self.shared, &self.turn, session, &self.stop, command).await?,
                    None => Some(End::Stopped),
                },
                event = session.next() => match event {
                    Ok(Some(event)) => self.event(session, event).await?,
                    Ok(None) => Some(End::Failed(Failure::Agent(AgentError::Failed))),
                    Err(error) => Some(End::Failed(Failure::Agent(error))),
                },
            };
            if let Some(end) = end {
                return Ok(end);
            }
        }
    }

    async fn event(
        &mut self,
        session: &dyn AgentSession,
        event: AgentEvent,
    ) -> Result<Option<End>, Error> {
        match event {
            AgentEvent::Output(output) => {
                emit_output(&self.shared, &self.turn, output, &self.inputs.messages).await?
            }
            AgentEvent::Conversation(conversation) => {
                if conversation.reference.is_empty()
                    || self
                        .shared
                        .services
                        .filter
                        .identity(&conversation.reference)
                        .is_err()
                {
                    return Ok(Some(End::Failed(Failure::Agent(AgentError::ResumeFailed))));
                }
                let thread = self.turn.thread_id.clone();
                self.shared
                    .journal
                    .edit(move |state| {
                        let record = state.threads.get_mut(&thread).ok_or(Error::InvalidState)?;
                        record.conversation = Some(conversation);
                        Ok(Change::Save(()))
                    })
                    .await?;
            }
            AgentEvent::NoticesRead(notes) => {
                self.inputs.receipt(&self.shared, &self.turn, notes).await?
            }
            AgentEvent::InputReady => {
                return self
                    .inputs
                    .feed(&self.shared, &self.turn, session, &self.stop)
                    .await;
            }
            AgentEvent::Idle if self.inputs.is_empty() => return Ok(Some(End::Finished(None))),
            AgentEvent::Idle => {
                return self
                    .inputs
                    .feed(&self.shared, &self.turn, session, &self.stop)
                    .await;
            }
            AgentEvent::Finished(reason) => return Ok(Some(End::Finished(Some(reason)))),
            AgentEvent::Child(event) => {
                self.children
                    .accept(&self.shared, &self.turn, event)
                    .await?
            }
        }
        Ok(None)
    }
}

pub(super) async fn emit_output(
    shared: &Shared,
    turn: &TurnContext,
    output: ReplyOutput,
    messages: &[MessageId],
) -> Result<(), Error> {
    let filter = &shared.services.filter;
    let event = match output {
        ReplyOutput::Thinking => BuiltinEvent::TurnThinking(turn.clone()),
        ReplyOutput::Delta { id, text } => {
            filter.identity(id.as_str())?;
            BuiltinEvent::AssistantDelta(AssistantDelta {
                turn: turn.clone(),
                message_id: id,
                text,
            })
        }
        ReplyOutput::Completed {
            id,
            text,
            mut answers,
        } => {
            filter.identity(id.as_str())?;
            let mut seen = BTreeSet::new();
            answers.retain(|id| messages.contains(id) && seen.insert(id.clone()));
            BuiltinEvent::AssistantCompleted(AssistantCompleted {
                turn: turn.clone(),
                message_id: id,
                text,
                user_message_ids: answers,
            })
        }
        ReplyOutput::Tool(tool) => {
            filter.identity(tool.id.as_str())?;
            BuiltinEvent::ToolUpdated(ToolUpdated {
                turn: turn.clone(),
                tool,
            })
        }
    };
    shared.emit(event).await
}

pub(super) async fn stopped(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|value| *value).await;
}

pub(super) async fn until_stopped<T>(
    stop: &watch::Receiver<bool>,
    work: impl Future<Output = T>,
) -> Option<T> {
    let mut stop = stop.clone();
    tokio::select! {
        biased;
        _ = stopped(&mut stop) => None,
        result = work => Some(result),
    }
}
