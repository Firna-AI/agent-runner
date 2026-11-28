//! The Claude session owns input, control requests, and provider state.

use std::future::pending;
use std::time::Duration;

use runner_core::protocol::credentials::LoginKind;
use runner_core::protocol::ids::MessageId;
use runner_core::protocol::turn_events::TurnEndReason;
use runner_core::protocol::turns::{AgentChoice, Effort};
use runner_core::{AgentError, AgentEvent, AgentInput, AgentStart, InputDisposition, async_trait};
use serde_json::{Value, json};
use tokio::time::{Instant, sleep_until, timeout};
use uuid::Uuid;

use crate::process::Pipe;
use crate::prompt::Prompts;
use crate::session::{Output, Provider, Request, Requests};

use super::background::Background;
use super::children::Children;
use super::inputs::Inputs;
use super::launch::effort;
use super::output::Replies;
use super::wire::{ControlPayload, Frame};

pub(super) const STOP_HOOK: &str = "turn-stop";

pub(super) struct Claude {
    pub(super) login_kind: LoginKind,
    pub(super) choice: AgentChoice,
    pub(super) reference: Option<String>,
    pub(super) started: bool,
    pub(super) replies: Replies,
    pub(super) inputs: Inputs,
    pub(super) background: Background,
    pub(super) children: Children,
    pub(super) interrupted: bool,
    pub(super) steering_ready: bool,
    pub(super) stream_open: bool,
    pub(super) assistant_error: Option<String>,
    pub(super) continued: bool,
    pub(super) reported: bool,
    pub(super) at_limit: bool,
    resuming: bool,
    instructions: Option<String>,
    initial: Option<AgentInput>,
    prompts: Prompts,
}

impl Claude {
    pub(super) fn new(request: AgentStart, prompts: Prompts) -> Self {
        let reference = request.conversation.map(|saved| saved.reference);
        Self {
            login_kind: request.credential.login_kind,
            choice: request.choice,
            resuming: reference.is_some(),
            reference,
            started: false,
            instructions: request.instructions,
            initial: Some(request.initial),
            prompts,
            replies: Replies::default(),
            inputs: Inputs::default(),
            background: Background::default(),
            children: Children::default(),
            interrupted: false,
            steering_ready: false,
            stream_open: false,
            assistant_error: None,
            continued: false,
            reported: false,
            at_limit: false,
        }
    }

    fn initialize(&mut self) -> Value {
        let mut request = json!({
            "subtype": "initialize",
            "hooks": {"Stop": [{"hookCallbackIds": [STOP_HOOK]}]},
            "forwardSubagentText": true,
            "forwardNestedSubagentToolCalls": true,
        });
        if let Some(instructions) = self.instructions.take() {
            request["appendSystemPrompt"] = Value::String(instructions);
        }
        request
    }

    async fn control(
        &mut self,
        pipe: &mut Pipe,
        request: Value,
        output: &Output,
    ) -> Result<ControlPayload, AgentError> {
        let id = Uuid::new_v4().to_string();
        timeout(Duration::from_secs(30), async {
            pipe.send(&json!({"type": "control_request", "request_id": id, "request": request}))
                .await?;
            loop {
                match pipe.read().await? {
                    Frame::ControlResponse { response } if response.request_id == id => {
                        return if response.subtype == "success" {
                            Ok(response.response.unwrap_or_default())
                        } else {
                            Err(self.failure())
                        };
                    }
                    frame => self.frame(pipe, frame, output).await?,
                }
            }
        })
        .await
        .or(Err(self.failure()))?
    }

    pub(super) fn failure(&self) -> AgentError {
        if self.resuming && !self.started {
            AgentError::ResumeFailed
        } else {
            AgentError::Failed
        }
    }

    async fn input(
        &mut self,
        pipe: &mut Pipe,
        input: AgentInput,
        output: &Output,
    ) -> Result<InputDisposition, AgentError> {
        if self.interrupted || self.at_limit || !self.inputs.can_send() {
            return Ok(InputDisposition::Deferred);
        }
        let prompt = self.prompts.build(input).await?;
        let uuid = self.submit(pipe, &prompt.text()).await?;
        self.background.input(prompt.message.is_some());
        self.inputs
            .sent(uuid, prompt.message.into_iter().collect(), prompt.notes);
        self.reported = false;
        output.input_started();
        Ok(InputDisposition::Accepted)
    }

    pub(super) async fn continue_reply(
        &mut self,
        pipe: &mut Pipe,
        answers: Vec<MessageId>,
    ) -> Result<(), AgentError> {
        let uuid = self.submit(pipe, "The connection to the model dropped before your last response finished. Continue from where you stopped. Do not repeat work that is already done. Start your reply with one short sentence that says the connection dropped and that you are continuing.").await?;
        self.inputs.sent(uuid, answers, Vec::new());
        self.background.input(false);
        Ok(())
    }

    async fn submit(&self, pipe: &mut Pipe, text: &str) -> Result<Uuid, AgentError> {
        let uuid = Uuid::new_v4();
        pipe.send(&json!({
            "type": "user",
            "uuid": uuid.to_string(),
            "session_id": self.reference.as_deref().unwrap_or_default(),
            "parent_tool_use_id": null,
            "message": { "role": "user", "content": text },
            "priority": "next",
        }))
        .await?;
        Ok(uuid)
    }

    async fn settings(
        &mut self,
        pipe: &mut Pipe,
        choice: AgentChoice,
        output: &Output,
    ) -> Result<(), AgentError> {
        if self.choice.model != choice.model {
            self.control(
                pipe,
                json!({"subtype":"set_model","model":choice.model}),
                output,
            )
            .await?;
        }
        self.control(pipe, json!({
            "subtype": "apply_flag_settings",
            "settings": {"effortLevel": effort(choice.effort), "fastMode": choice.fast, "ultracode": choice.effort == Effort::Ultra}
        }), output).await?;
        if self.choice.effort == Effort::None || choice.effort == Effort::None {
            self.thinking(pipe, choice.effort, output).await?;
        }
        self.choice = choice;
        Ok(())
    }

    async fn thinking(
        &mut self,
        pipe: &mut Pipe,
        level: Effort,
        output: &Output,
    ) -> Result<(), AgentError> {
        self.control(
            pipe,
            json!({
                "subtype": "set_max_thinking_tokens",
                "max_thinking_tokens": (level == Effort::None).then_some(0),
            }),
            output,
        )
        .await?;
        Ok(())
    }

    pub(super) fn ready(&mut self, output: &Output) {
        if self.reported || self.inputs.pending() {
            return;
        }
        let limit = self
            .background
            .deadline()
            .is_some_and(|deadline| deadline <= Instant::now());
        if limit {
            self.reported = true;
            self.at_limit = true;
            output.send(AgentEvent::Finished(TurnEndReason::BackgroundWorkLimit));
        } else if self.background.idle() {
            self.reported = true;
            output.send(AgentEvent::Idle);
        }
    }
}

#[async_trait]
impl Provider for Claude {
    async fn run(
        &mut self,
        pipe: &mut Pipe,
        mut requests: Requests,
        output: &Output,
    ) -> Result<(), AgentError> {
        let initialize = self.initialize();
        if let Err(error) = self.control(pipe, initialize, output).await {
            return Err(if self.resuming && !self.started {
                AgentError::ResumeFailed
            } else {
                error
            });
        }
        if self.choice.effort == Effort::None {
            self.thinking(pipe, self.choice.effort, output).await?;
        }
        let initial = self.initial.take().ok_or(AgentError::Failed)?;
        self.input(pipe, initial, output).await?;
        loop {
            let deadline = self
                .background
                .deadline()
                .filter(|_| !self.reported && !self.inputs.pending());
            tokio::select! {
                frame = pipe.read() => self.frame(pipe, frame.or(Err(self.failure()))?, output).await?,
                request = requests.recv() => match request {
                    Some(Request::Input(input, reply)) => {
                        let result = if self.steering_ready {
                            self.input(pipe, input, output).await
                        } else {
                            Ok(InputDisposition::Deferred)
                        };
                        let _ = reply.send(result);
                    }
                    Some(Request::Interrupt(reply)) => {
                        // Before the first reply begins, Claude can list the initial
                        // input even though the interrupt aborts its pending dispatch.
                        let can_have_waiting_inputs = self.steering_ready;
                        self.interrupted = self.inputs.pending();
                        let receipt = self.control(pipe, json!({"subtype": "interrupt"}), output).await
                            .map(|receipt| {
                                if can_have_waiting_inputs {
                                    self.inputs.queued_messages(&receipt.still_queued)
                                } else {
                                    Vec::new()
                                }
                            });
                        let _ = reply.send(receipt);
                    }
                    Some(Request::Settings(choice, reply)) => { let _ = reply.send(self.settings(pipe, choice, output).await); }
                    None => return Ok(()),
                },
                _ = wait(deadline) => self.ready(output),
            }
        }
    }
}

async fn wait(deadline: Option<Instant>) {
    if let Some(deadline) = deadline {
        sleep_until(deadline).await;
    } else {
        pending::<()>().await;
    }
}
