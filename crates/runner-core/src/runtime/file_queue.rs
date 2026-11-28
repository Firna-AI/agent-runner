//! Order attachment I/O with the commands of its thread.

use std::collections::{BTreeMap, VecDeque};
use std::future::pending;
use std::sync::Arc;

use runner_protocol::commands::{BuiltinCommand, Command};
use runner_protocol::handshake::KnownCapability;
use runner_protocol::ids::{ThreadId, TurnId};
use runner_protocol::turn_events::TurnContext;
use tokio::sync::oneshot;
use tokio::task::JoinSet;

use crate::error::Error;
use crate::file_service::ResolvedAttachment;
use crate::link::{IncomingCommand, Negotiated};
use crate::state::TurnRecord;

use super::Shared;
use super::engine::Engine;
use super::update_jobs::ServiceJobs;

pub(super) type ResolvedAttachments = Option<Vec<ResolvedAttachment>>;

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

struct Input {
    command: IncomingCommand,
    negotiated: Arc<Negotiated>,
}

pub(super) struct Completed {
    thread: ThreadId,
    input: Option<(Input, ResolvedAttachments)>,
}

impl Engine {
    pub(super) async fn order_file_command(
        &mut self,
        command: IncomingCommand,
        negotiated: Arc<Negotiated>,
        jobs: &ServiceJobs,
    ) -> Result<(), Error> {
        if let Some(input) = self.file_queue.route(
            &self.shared,
            Input {
                command,
                negotiated,
            },
        ) {
            self.command(input.command, input.negotiated, jobs, None)
                .await?;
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
            self.command(input.command, input.negotiated, jobs, attachments)
                .await?;
        }
        for input in waiting.commands {
            self.order_file_command(input.command, input.negotiated, jobs)
                .await?;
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
            let attachments = tokio::select! {
                _ = cancelled => None,
                attachments = input.resolve(&shared, &context) => attachments,
            };
            Ok(Completed {
                thread,
                input: Some((input, attachments)),
            })
        });
    }
}

impl Input {
    fn builtin(&self) -> Option<&BuiltinCommand> {
        match &self.command {
            IncomingCommand::Valid(command) => match &**command {
                Command::Builtin(builtin) => Some(builtin),
                Command::Extension(_) => None,
            },
            _ => None,
        }
    }

    fn thread(&self) -> Option<&ThreadId> {
        if let IncomingCommand::MalformedTurn(turn) = &self.command {
            return Some(&turn.turn.thread_id);
        }
        match self.builtin()? {
            BuiltinCommand::AttachmentPut(command) => Some(&command.thread_id),
            BuiltinCommand::Turn(command) => Some(&command.thread_id),
            BuiltinCommand::Message(command) => Some(&command.thread_id),
            BuiltinCommand::Interrupt(command) => Some(&command.thread_id),
            BuiltinCommand::Notice(command) => Some(&command.thread_id),
            BuiltinCommand::Settings(command) => Some(&command.thread_id),
            _ => None,
        }
    }

    async fn resolve(&self, shared: &Shared, turn: &TurnContext) -> ResolvedAttachments {
        let ids = match self.builtin()? {
            BuiltinCommand::Turn(command) => command.attachments.as_deref(),
            BuiltinCommand::Message(command) => command.attachments.as_deref(),
            _ => None,
        }?;
        if !self
            .negotiated
            .capabilities
            .contains(&KnownCapability::Attachments)
            || shared.check_turn(turn).is_err()
            || shared
                .journal
                .inspect(|state| matches!(state.turn(turn), Some(TurnRecord::Ended)))
                .await
        {
            return None;
        }
        shared
            .services
            .files
            .operations()
            .attachments(&turn.thread_id, ids)
            .await
            .ok()
            .filter(|files| files.len() == ids.len())
    }
}
