//! Codex root turn creation, in-flight steering, and reply-boundary settings.

use std::path::PathBuf;

use runner_core::protocol::ids::CommandId;
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::protocol::turns::{AgentChoice, Effort};
use runner_core::{
    AgentError, AgentEvent, AgentInput, Conversation, InputDisposition, async_trait,
};
use uuid::Uuid;

use crate::opening::Opening;
use crate::process::Pipe;
use crate::prompt::{Part, Prompt};
use crate::session::{InterruptReceipt, Output, Provider, Request, Requests};

use super::config::Login;
use super::events::Events;
use super::root::Input;
use super::rpc::{Fault, Rpc};
use super::threads::Setup;
use super::wire::requests::{TurnInterruptParams, TurnStartParams, TurnSteerParams, UserInput};
use super::wire::responses::{TurnResponse, TurnSteerResponse};

pub(super) struct Codex {
    setup: Setup,
    choice: AgentChoice,
    initial: Option<AgentInput>,
    events: Events,
}

impl Codex {
    pub(super) fn new(
        opening: Opening,
        login: Login,
        api_key: Option<SensitiveString>,
        directory: PathBuf,
    ) -> Self {
        Self {
            setup: Setup {
                token: api_key,
                login,
                directory,
                instructions: opening.instructions,
                conversation: opening.conversation.map(|saved| saved.reference),
            },
            choice: opening.choice,
            initial: Some(opening.initial),
            events: Events::default(),
        }
    }

    async fn input(
        &mut self,
        rpc: &mut Rpc<'_>,
        command_id: Option<CommandId>,
        input: AgentInput,
        output: &Output,
    ) -> Result<InputDisposition, AgentError> {
        let root = &mut self.events.root;
        let active = root.active();
        if input.message.is_none()
            && (active.is_none() || !root.held.is_empty())
            && let Some(id) = command_id
        {
            root.hold_notices(id, input.notices);
            return Ok(InputDisposition::Accepted);
        }
        if root.interrupting || (active.is_some() && root.choice.as_ref() != Some(&self.choice)) {
            return Ok(InputDisposition::Deferred);
        }
        let standalone = command_id
            .as_ref()
            .filter(|_| input.message.is_none())
            .map(|id| (id.clone(), input.notices.clone()));
        let prompt = Prompt::build(input, command_id, &root.held)?;
        let id = Uuid::new_v4().to_string();
        let (input, wire) = prepare(prompt, id);
        let disposition = if let Some(turn_id) = active.map(str::to_owned) {
            self.steer(rpc, turn_id, input, wire, output).await?
        } else {
            self.start_turn(rpc, input, wire, output).await?;
            InputDisposition::Accepted
        };
        if disposition == InputDisposition::Accepted {
            self.events.root.held.clear();
        } else if let Some((id, notices)) = standalone {
            self.events.root.hold_notices(id, notices);
            return Ok(InputDisposition::Accepted);
        }
        Ok(disposition)
    }

    async fn steer(
        &mut self,
        rpc: &mut Rpc<'_>,
        turn_id: String,
        input: Input,
        mut wire: Vec<UserInput>,
        output: &Output,
    ) -> Result<InputDisposition, AgentError> {
        let initial_len = wire.len();
        let skill_paths: Vec<_> = wire
            .iter()
            .filter_map(|item| match item {
                UserInput::Skill { path, .. } => Some(path),
                _ => None,
            })
            .collect();
        if !skill_paths.is_empty() {
            let paths = serde_json::to_string(&skill_paths).or(Err(AgentError::Failed))?;
            wire.push(UserInput::Text {
                text: format!("Read and follow the selected SKILL.md files.\n{paths}"),
                text_elements: Vec::new(),
            });
        }
        let params = TurnSteerParams {
            thread_id: self.events.root.thread.clone(),
            expected_turn_id: turn_id.clone(),
            input: wire,
            client_user_message_id: input.id.clone(),
        };
        self.events.root.offered(input);
        let result: Result<TurnSteerResponse, Fault> =
            rpc.call(&mut self.events, "turn/steer", &params).await;
        match result {
            Ok(response) if response.turn_id == turn_id => {
                self.events.root.accepted(&params.client_user_message_id);
                Ok(InputDisposition::Accepted)
            }
            Err(Fault::InactiveTurn) => {
                let input = self
                    .events
                    .root
                    .rejected(&params.client_user_message_id)
                    .ok_or(AgentError::Failed)?;
                if input.message.is_none() || self.events.root.active().is_some() {
                    return Ok(InputDisposition::Deferred);
                }
                let mut wire = params.input;
                wire.truncate(initial_len);
                self.start_turn(rpc, input, wire, output).await?;
                Ok(InputDisposition::Accepted)
            }
            _ => Err(AgentError::Failed),
        }
    }

    async fn start_turn(
        &mut self,
        rpc: &mut Rpc<'_>,
        input: Input,
        wire: Vec<UserInput>,
        output: &Output,
    ) -> Result<(), AgentError> {
        self.events.root.begin(self.choice.clone());
        let params = TurnStartParams {
            thread_id: self.events.root.thread.clone(),
            client_user_message_id: input.id.clone(),
            input: wire,
            model: self.choice.model.clone(),
            effort: effort(self.choice.effort).to_owned(),
            service_tier_for_turn: if self.choice.fast {
                "priority"
            } else {
                "default"
            }
            .to_owned(),
        };
        self.events.root.offered(input);
        output.input_started();
        let response: TurnResponse = rpc
            .call(&mut self.events, "turn/start", &params)
            .await
            .or(Err(AgentError::Failed))?;
        self.events.root.accepted(&params.client_user_message_id);
        self.events.root.started(response.turn);
        Ok(())
    }

    async fn interrupt(&mut self, rpc: &mut Rpc<'_>) -> Result<InterruptReceipt, AgentError> {
        let root = &mut self.events.root;
        let Some(turn_id) = root.active().map(str::to_owned) else {
            return Ok((Vec::new(), root.take_unconsumed()));
        };
        let params = TurnInterruptParams {
            thread_id: root.thread.clone(),
            turn_id,
        };
        root.interrupting = true;
        match rpc
            .control(&mut self.events, "turn/interrupt", &params)
            .await
        {
            Ok(()) | Err(Fault::InactiveTurn) => {
                Ok((Vec::new(), self.events.root.take_unconsumed()))
            }
            Err(_) => Err(AgentError::Failed),
        }
    }
}

#[async_trait]
impl Provider for Codex {
    fn finish(&mut self, _: &Output) -> Vec<CommandId> {
        self.events.root.take_unconsumed()
    }

    async fn run(
        &mut self,
        pipe: &mut Pipe,
        mut requests: Requests,
        output: &Output,
    ) -> Result<(), AgentError> {
        let mut rpc = Rpc::new(pipe, output);
        let reference = self
            .setup
            .connect(&mut rpc, &mut self.events, &self.choice.model)
            .await?;
        self.events.root.thread = reference.clone();
        output.send(AgentEvent::Conversation(Conversation {
            reference,
            login_kind: self.setup.login.kind().into(),
        }));
        let initial = self.initial.take().ok_or(AgentError::Failed)?;
        self.input(&mut rpc, None, initial, output).await?;
        loop {
            tokio::select! {
                frame = rpc.read() => {
                    rpc.dispatch(frame.or(Err(AgentError::Failed))?, &mut self.events).await.or(Err(AgentError::Failed))?;
                }
                request = requests.recv() => match request {
                    Some(Request::Input(id, input, reply)) => { let _ = reply.send(self.input(&mut rpc, Some(id), input, output).await); }
                    Some(Request::Interrupt(reply)) => {
                        let receipt = self.interrupt(&mut rpc).await;
                        output.interrupt_reply(reply, receipt).await;
                    }
                    Some(Request::Settings(choice, reply)) => {
                        self.choice = choice;
                        if !self.events.root.interrupting && self.events.root.choice.as_ref() == Some(&self.choice) {
                            output.send(AgentEvent::InputReady);
                        }
                        let _ = reply.send(Ok(()));
                    }
                    None => return Ok(()),
                },
            }
        }
    }
}

fn prepare(prompt: Prompt, id: String) -> (Input, Vec<UserInput>) {
    let wire = prompt
        .parts
        .into_iter()
        .map(|part| match part {
            Part::Text(text) => UserInput::Text {
                text,
                text_elements: Vec::new(),
            },
            Part::Image(path) => UserInput::LocalImage {
                path: path.to_string_lossy().into_owned(),
            },
            Part::Skill(skill) => UserInput::Skill {
                name: skill.name,
                path: skill.path,
            },
        })
        .collect();
    (
        Input {
            id,
            message: prompt.message,
            receipts: prompt.receipts,
            consumed: false,
        },
        wire,
    )
}

fn effort(effort: Effort) -> &'static str {
    match effort {
        Effort::None => "none",
        Effort::Low => "low",
        Effort::Medium => "medium",
        Effort::High => "high",
        Effort::Xhigh => "xhigh",
        Effort::Max => "max",
        Effort::Ultra => "ultra",
    }
}
