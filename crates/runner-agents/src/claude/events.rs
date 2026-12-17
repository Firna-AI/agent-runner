//! Convert Claude frames to runner events and handle provider-initiated controls.

use runner_core::protocol::credentials::TurnLoginKind;
use runner_core::protocol::turn_events::TurnEndReason;
use runner_core::{AgentError, AgentEvent, Conversation, ReplyOutput};
use serde_json::json;
use tokio::time::Instant;

use crate::process::Pipe;
use crate::session::Output;

use super::session::{Claude, STOP_HOOK};
use super::wire::{Block, Control, Frame, Partial, ResultFrame, System, UserContent};

impl Claude {
    pub(super) async fn frame(
        &mut self,
        pipe: &mut Pipe,
        frame: Frame,
        output: &Output,
    ) -> Result<(), AgentError> {
        match frame {
            Frame::ControlRequest {
                request_id,
                request,
            } => {
                self.callback(pipe, request_id, request).await?;
            }
            Frame::System(event) => self.system(event, output),
            Frame::StreamEvent {
                event,
                route,
                input,
            } => {
                if route.is_root() {
                    self.background.activity();
                    match &event {
                        Partial::MessageStart { .. } => self.stream_open = true,
                        Partial::MessageStop => self.stream_open = false,
                        _ => {}
                    }
                    let answers = self.inputs.observe(input.ids(), output);
                    self.replies.partial(event, answers, &output.reply(None));
                    self.open_steering(output);
                } else if let Some(child) = self.children.route(&route, &self.choice, None, output)
                {
                    child
                        .replies
                        .partial(event, &[], &output.reply(Some(&child.id)));
                }
            }
            Frame::Assistant {
                message,
                error,
                synthetic,
                route,
                input,
            } => {
                if route.is_root() {
                    self.background.activity();
                    let answers = self.inputs.observe(input.ids(), output);
                    if error.is_some() {
                        self.assistant_error = error;
                    } else if !synthetic {
                        self.replies
                            .assistant(message, answers, &output.reply(None));
                    }
                    self.open_steering(output);
                } else if error.is_none() && !synthetic {
                    let child =
                        self.children
                            .route(&route, &self.choice, message.model.as_deref(), output);
                    if let Some(child) = child {
                        child
                            .replies
                            .assistant(message, &[], &output.reply(Some(&child.id)));
                    }
                }
            }
            Frame::User { message, route } => {
                if let UserContent::Blocks(blocks) = message.content {
                    for block in blocks {
                        if let Block::ToolResult {
                            tool_use_id,
                            is_error,
                        } = block
                        {
                            if route.is_root() {
                                self.replies.tool_result(
                                    &tool_use_id,
                                    is_error,
                                    &output.reply(None),
                                );
                            } else if let Some(child) =
                                self.children.route(&route, &self.choice, None, output)
                            {
                                child.replies.tool_result(
                                    &tool_use_id,
                                    is_error,
                                    &output.reply(Some(&child.id)),
                                );
                            }
                        }
                    }
                }
            }
            Frame::Result(result) => self.result(pipe, result, output).await?,
            _ => {}
        }
        self.ready(output);
        Ok(())
    }

    fn open_steering(&mut self, output: &Output) {
        if !std::mem::replace(&mut self.steering_ready, true) && !self.interrupted {
            output.send(AgentEvent::InputReady);
        }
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

    fn system(&mut self, event: System, output: &Output) {
        match event {
            System::Init { session_id } => {
                self.started = true;
                if self.reference.as_ref() != Some(&session_id) {
                    self.reference = Some(session_id.clone());
                    output.send(AgentEvent::Conversation(Conversation {
                        reference: session_id,
                        login_kind: self.login_kind,
                    }));
                }
            }
            System::ThinkingTokens => {
                output.reply(None).send(ReplyOutput::Thinking);
                self.open_steering(output);
            }
            System::SessionStateChanged { state } => {
                if state == "running" && self.background.waiting() && !self.inputs.pending() {
                    self.inputs.clear_association();
                }
                self.background.state(&state);
            }
            System::BackgroundTasksChanged { tasks } => self.background.tasks(tasks),
            System::TaskStarted(task) => self.children.start(task, &self.choice, output),
            System::TaskNotification {
                task_id,
                run_id,
                status,
            } => {
                self.children
                    .finish(&task_id, run_id.as_deref(), status == "failed", output);
            }
            System::Other => {}
        }
    }

    async fn callback(
        &mut self,
        pipe: &mut Pipe,
        request_id: String,
        request: Control,
    ) -> Result<(), AgentError> {
        let response = match request {
            Control::HookCallback { callback_id, input } => {
                let note = if callback_id == STOP_HOOK
                    && input.hook_event_name == "Stop"
                    && input.agent_id.is_none()
                {
                    self.background.note(input)
                } else {
                    None
                };
                let result = match note {
                    Some(note) => {
                        json!({"hookSpecificOutput": {"hookEventName": "Stop", "additionalContext": note}})
                    }
                    None => json!({}),
                };
                json!({"request_id": request_id, "subtype":"success", "response":result})
            }
            Control::Other => {
                json!({"request_id": request_id, "subtype":"error", "error":"Unsupported control request."})
            }
        };
        pipe.send(&json!({"type":"control_response", "response":response}))
            .await
            .or(Err(AgentError::Failed))
    }

    async fn result(
        &mut self,
        pipe: &mut Pipe,
        result: ResultFrame,
        output: &Output,
    ) -> Result<(), AgentError> {
        let wake = result
            .origin
            .as_ref()
            .is_some_and(|origin| origin.kind == "task-notification");
        if wake && !self.background.waiting() && !self.inputs.matches(result.input.ids()) {
            return Ok(());
        }
        let interrupted = std::mem::take(&mut self.interrupted);
        let failed = result.is_error || result.subtype != "success";
        let completed = !failed && !interrupted;
        self.steering_ready = true;
        let answers = self
            .inputs
            .complete(result.input.ids(), wake, completed, output);
        self.replies
            .result(if completed { &answers } else { &[] }, &output.reply(None));
        let stream_open = std::mem::take(&mut self.stream_open);
        let assistant_error = self.assistant_error.take();
        if !interrupted && failed {
            if matches!(
                assistant_error.as_deref(),
                Some("authentication_failed" | "oauth_org_not_allowed" | "cloud_credential_error")
            ) {
                return Err(if self.login_kind == TurnLoginKind::Machine {
                    AgentError::NoLogin
                } else {
                    self.failure()
                });
            }
            if !dropped(&result, stream_open) {
                return Err(self.failure());
            }
            if std::mem::replace(&mut self.continued, true) {
                return Err(AgentError::AnswerDropped);
            }
            return self.continue_reply(pipe, answers).await;
        }
        if completed && !answers.is_empty() {
            output.send(AgentEvent::InputsAnswered(answers));
        }
        if !self.inputs.pending() {
            self.background.result();
        }
        if self
            .background
            .deadline()
            .is_none_or(|deadline| deadline > Instant::now())
        {
            output.send(AgentEvent::InputReady);
        }
        Ok(())
    }
}

fn dropped(result: &ResultFrame, stream_open: bool) -> bool {
    stream_open
        || result
            .errors
            .iter()
            .chain(result.result.iter())
            .any(|cause| {
                let cause = cause.to_ascii_lowercase();
                (cause.contains("the response above may be incomplete")
                    && [
                        "mid-response",
                        "response stopped arriving",
                        "part of the response never arrived",
                        "response stream was malformed",
                    ]
                    .iter()
                    .any(|pattern| cause.contains(pattern)))
                    || (cause.contains("try again")
                        && [
                            "before a response was produced",
                            "and no response was produced",
                        ]
                        .iter()
                        .any(|pattern| cause.contains(pattern)))
            })
}
