//! Order attachment I/O with the commands of its thread.

mod input;

use std::collections::{BTreeMap, VecDeque};
use std::future::pending;
use std::sync::Arc;

use runner_protocol::commands::BuiltinCommand;
use runner_protocol::ids::{ThreadId, TurnId};
use runner_protocol::turn_events::TurnContext;
use tokio::sync::oneshot;
use tokio::task::JoinSet;

use crate::error::Error;
use crate::file_service::ResolvedAttachment;
use crate::link::{CommandPermit, Negotiated, QueuedCommand};

use super::Shared;
use super::engine::Engine;
use super::file_input::ReservedMessage;
use super::turn::stopped;
use super::update_jobs::ServiceJobs;

use self::input::Input;

pub(super) type ResolvedAttachments = Option<Vec<ResolvedAttachment>>;

pub(super) struct FileInputs {
    pub(super) attachments: ResolvedAttachments,
    pub(super) reservation: Option<ReservedMessage>,
    pub(super) permit: CommandPermit,
}

#[derive(Default)]
pub(super) struct FileQueue {
    waiting: BTreeMap<ThreadId, PendingThread>,
    running: JoinSet<Result<Completed, Error>>,
}

#[derive(Default)]
struct PendingThread {
    commands: VecDeque<Input>,
    lookup: Option<(TurnId, oneshot::Sender<()>)>,
}

pub(super) struct Completed {
    thread: ThreadId,
    input: Option<(Input, ResolvedAttachments)>,
}

impl Engine {
    pub(super) async fn order_file_command(
        &mut self,
        command: QueuedCommand,
        negotiated: Arc<Negotiated>,
        jobs: &ServiceJobs,
    ) -> Result<(), Error> {
        self.schedule_file_input(
            Input {
                command: command.input,
                guards: command.guards,
                negotiated,
                reservation: None,
                permit: command.permit,
            },
            jobs,
        )
        .await
    }

    async fn schedule_file_input(
        &mut self,
        mut input: Input,
        jobs: &ServiceJobs,
    ) -> Result<(), Error> {
        match input.builtin() {
            Some(BuiltinCommand::Message(message))
                if input.reservation.is_none()
                    && (message
                        .attachments
                        .as_ref()
                        .is_some_and(|ids| !ids.is_empty())
                        || self.file_queue.waiting.contains_key(&message.thread_id)) =>
            {
                input.reservation = self.reserve_file_message(message, &input.permit).await?;
            }
            Some(BuiltinCommand::Interrupt(command))
                if self
                    .active
                    .get(&command.thread_id)
                    .is_some_and(|active| active.id == command.turn_id) =>
            {
                return input.dispatch(self, jobs, None).await;
            }
            _ => {}
        }
        if let Some(input) = self.file_queue.route(&self.shared, input) {
            input.dispatch(self, jobs, None).await?;
        }
        Ok(())
    }

    pub(super) async fn resume_file_commands(
        &mut self,
        done: Completed,
        jobs: &ServiceJobs,
    ) -> Result<(), Error> {
        let waiting = self
            .file_queue
            .waiting
            .remove(&done.thread)
            .ok_or(Error::Task)?;
        if let Some((input, attachments)) = done.input {
            input.dispatch(self, jobs, attachments).await?;
        }
        for input in waiting.commands {
            self.schedule_file_input(input, jobs).await?;
        }
        Ok(())
    }
}

impl FileQueue {
    pub(super) fn is_empty(&self) -> bool {
        self.running.is_empty()
    }

    pub(super) async fn next(&mut self) -> Result<Completed, Error> {
        if self.is_empty() {
            return pending().await;
        }
        self.running
            .join_next()
            .await
            .ok_or(Error::Task)?
            .or(Err(Error::Task))?
    }

    pub(super) fn abort(&mut self) {
        self.running.abort_all();
    }

    fn route(&mut self, shared: &Arc<Shared>, input: Input) -> Option<Input> {
        if let Some(BuiltinCommand::Stop(stop)) = input.builtin()
            && let Some(thread) = self.waiting.get_mut(&stop.thread_id)
            && thread
                .lookup
                .as_ref()
                .is_some_and(|(turn, _)| turn == &stop.turn_id)
            && let Some((_, cancel)) = thread.lookup.take()
        {
            let _ = cancel.send(());
        }
        let Some(thread) = input.thread().cloned() else {
            return Some(input);
        };
        if let Some(waiting) = self.waiting.get_mut(&thread) {
            waiting.commands.push_back(input);
            return None;
        }
        let shared = shared.clone();
        match input.builtin() {
            Some(BuiltinCommand::AttachmentPut(part)) => {
                let part = part.clone();
                self.waiting
                    .insert(thread.clone(), PendingThread::default());
                self.running.spawn(async move {
                    shared.put_attachment(part, &input.negotiated).await?;
                    drop(input.permit);
                    Ok(Completed {
                        thread,
                        input: None,
                    })
                });
            }
            Some(BuiltinCommand::Turn(command))
                if command
                    .attachments
                    .as_ref()
                    .is_some_and(|ids| !ids.is_empty()) =>
            {
                self.resolve(shared, thread, input);
            }
            Some(BuiltinCommand::Message(command))
                if command
                    .attachments
                    .as_ref()
                    .is_some_and(|ids| !ids.is_empty()) =>
            {
                self.resolve(shared, thread, input);
            }
            _ => return Some(input),
        }
        None
    }

    fn resolve(&mut self, shared: Arc<Shared>, thread: ThreadId, input: Input) {
        let (cancel, cancelled) = oneshot::channel();
        let turn = match input.builtin() {
            Some(BuiltinCommand::Turn(command)) => command.turn_id.clone(),
            Some(BuiltinCommand::Message(command)) => command.turn_id.clone(),
            _ => return,
        };
        self.waiting.insert(
            thread.clone(),
            PendingThread {
                commands: VecDeque::new(),
                lookup: Some((turn.clone(), cancel)),
            },
        );
        self.running.spawn(async move {
            let context = TurnContext {
                thread_id: thread.clone(),
                turn_id: turn,
            };
            let mut stop = input
                .reservation
                .as_ref()
                .map(|reserved| reserved.stop.clone());
            let attachments = tokio::select! {
                biased;
                _ = cancelled => None,
                _ = async {
                    match &mut stop {
                        Some(stop) => stopped(stop).await,
                        None => pending().await,
                    }
                } => None,
                attachments = input.resolve(&shared, &context) => attachments,
            };
            Ok(Completed {
                thread,
                input: Some((input, attachments)),
            })
        });
    }
}
