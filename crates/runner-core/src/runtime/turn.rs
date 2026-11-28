//! One cancellable driver session for an accepted turn.

use std::collections::BTreeSet;
use std::future::Future;
use std::sync::Arc;

use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::ids::NoticeId;
use runner_protocol::turn_events::{TurnContext, TurnStarted};
use runner_protocol::turns::AgentChoice;
use tokio::sync::{mpsc, watch};

use crate::agent::{AgentEvent, AgentSession, AgentStart};
use crate::error::{AgentError, Error};
use crate::file_service::TurnSkills;
use crate::link::Negotiated;
use crate::services::ExtensionStart;
use crate::state::Change;

use super::Shared;
use super::child::Children;
use super::end::{End, Failure};
use super::file_input::add_skills;
use super::intake::Intake;
use super::output::emit_output;
use super::steering::{Inputs, Steered, Steering};

pub(super) struct TurnWorker {
    pub(super) shared: Arc<Shared>,
    pub(super) request: AgentStart,
    pub(super) read: BTreeSet<NoticeId>,
    pub(super) negotiated: Arc<Negotiated>,
    pub(super) stop: watch::Receiver<bool>,
    pub(super) commands: mpsc::UnboundedReceiver<Steered>,
    pub(super) intake: Arc<Intake>,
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
        let inputs = Inputs::new(self.read, &mut self.request.initial, self.intake.clone());
        let start = ExtensionStart {
            turn: turn.clone(),
            choice: choice.clone(),
        };
        let (checkpoint, skills) = match until_stopped(&self.stop, async {
            let checkpoint = self.shared.turn_checkpoint(&turn).await;
            let skills = self
                .shared
                .turn_file_skills(&mut self.request, &self.negotiated)
                .await;
            self.shared.agent_start(&self.negotiated, &start).await?;
            Ok::<_, Error>((checkpoint, skills))
        })
        .await
        {
            Some(result) => result?,
            None => {
                return self
                    .intake
                    .finish(&self.shared, turn, End::Stopped, None, self.stop)
                    .await;
            }
        };

        let mcp = self.shared.tools.activate(
            &self.request.runner_mcp,
            turn.clone(),
            self.request.tools.clone(),
            self.request
                .credential
                .git_credential_url
                .as_ref()
                .map(|_| self.request.credential.clone()),
            self.stop.clone(),
            filter,
        )?;
        let session = match until_stopped(
            &self.stop,
            self.shared.services.driver.start(self.request),
        )
        .await
        {
            Some(Ok(session)) => session,
            Some(Err(error)) => {
                mcp.close().await;
                return self
                    .intake
                    .finish(
                        &self.shared,
                        turn,
                        End::Failed(Failure::Agent(error)),
                        None,
                        self.stop,
                    )
                    .await;
            }
            None => {
                mcp.close().await;
                return self
                    .intake
                    .finish(&self.shared, turn, End::Stopped, None, self.stop)
                    .await;
            }
        };
        let mut running = Running {
            shared: self.shared,
            turn: turn.clone(),
            inputs,
            children: Children::default(),
            commands: self.commands,
            intake: self.intake,
            skills,
        };
        let result = until_stopped(&self.stop, async {
            running.started(choice).await?;
            mcp.ready();
            running.run(&*session).await
        })
        .await
        .unwrap_or(Ok(End::Stopped));
        running.intake.close()?;
        let (closed, ()) = tokio::join!(biased; session.close(), mcp.close());
        let mut end = match result {
            Err(Error::Identity) => End::Failed(Failure::Agent(AgentError::Failed)),
            result => result?,
        };
        for event in closed.events {
            if matches!(
                event,
                AgentEvent::InputReady
                    | AgentEvent::Idle
                    | AgentEvent::Finished(_)
                    | AgentEvent::InputsAnswered(_)
            ) {
                continue;
            }
            match running.event(&*session, event).await {
                Err(Error::Identity) => end = End::Failed(Failure::Agent(AgentError::Failed)),
                Ok(Some(failure)) => end = failure,
                Ok(None) => {}
                Err(error) => return Err(error),
            }
        }
        running
            .inputs
            .restore(&running.shared, &turn, closed.unconsumed)
            .await?;
        running
            .intake
            .finish(&running.shared, turn, end, checkpoint, self.stop)
            .await
    }
}

struct Running {
    shared: Arc<Shared>,
    turn: TurnContext,
    inputs: Inputs,
    children: Children,
    commands: mpsc::UnboundedReceiver<Steered>,
    intake: Arc<Intake>,
    skills: Option<Box<dyn TurnSkills>>,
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
            let end = tokio::select! {
                biased;
                command = self.commands.recv() => match command {
                    Some(mut command) => {
                        if let (Some(skills), Steering::Input(input)) = (&self.skills, &mut command.work) {
                            add_skills(input, &**skills);
                        }
                        self.inputs.steer(&self.shared, &self.turn, session, command).await?
                    }
                    None => Some(End::Stopped),
                },
                event = session.next() => match event {
                    Ok(Some(event)) => self.event(session, event).await?,
                    Ok(None) => Some(End::Failed(Failure::Agent(AgentError::Failed))),
                    Err(error) => Some(End::Failed(Failure::Agent(error))),
                },
            };
            if let Some(end) = end {
                self.intake.close()?;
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
            AgentEvent::InputConsumed {
                command_id,
                notices,
            } => {
                self.inputs
                    .consumed(&self.shared, &self.turn, command_id.as_ref(), notices)
                    .await?
            }
            AgentEvent::InputsAnswered(answers) => self.inputs.answered(&answers),
            AgentEvent::Idle if self.inputs.is_empty() && self.intake.close_if_idle()? => {
                return Ok(Some(End::Finished(None)));
            }
            AgentEvent::InputReady | AgentEvent::Idle => {
                return self.inputs.feed(&self.shared, &self.turn, session).await;
            }
            AgentEvent::Finished(reason) => {
                if !self.inputs.waiting_for_agent_replies() {
                    return Ok(Some(End::Finished(Some(reason))));
                }
            }
            AgentEvent::Child(event) => {
                self.children
                    .accept(&self.shared, &self.turn, event)
                    .await?
            }
        }
        Ok(None)
    }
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
