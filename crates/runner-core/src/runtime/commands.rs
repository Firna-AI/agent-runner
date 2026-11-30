//! Deduplication, turn commands, and priority Stop routing.

use std::sync::Arc;

use runner_protocol::commands::{BuiltinCommand, Command};
use runner_protocol::handshake::KnownCapability;
use runner_protocol::ids::{CommandId, ThreadId};
use runner_protocol::turn_events::TurnContext;
use runner_protocol::turns::{AgentChoice, TurnControl};

use crate::agent::AgentInput;
use crate::error::Error;
use crate::link::{IncomingCommand, Negotiated, command_id};

use super::Shared;
use super::end::End;
use super::engine::Engine;
use super::file_commands::FileReadJob;
use super::file_queue::FileInputs;
use super::file_reports::allows_report;
use super::reports::ReportJob;
use super::steering::{Steered, Steering};
use super::update_jobs::ServiceJobs;

impl Engine {
    pub(super) async fn command(
        &mut self,
        incoming: IncomingCommand,
        negotiated: Arc<Negotiated>,
        jobs: &ServiceJobs,
        files: FileInputs,
    ) -> Result<(), Error> {
        let command = match incoming {
            IncomingCommand::Valid(command) => *command,
            IncomingCommand::MalformedTurn(turn) => {
                self.shared
                    .screen_turn(&turn.turn, turn.command_id, None)
                    .await?;
                return Ok(());
            }
            IncomingCommand::Invalid => return self.shared.invalid(None).await,
        };
        let filter = &self.shared.services.filter;
        let id = command_id(&command).clone();
        let Command::Builtin(command) = command else {
            if let Command::Extension(command) = command
                && negotiated.active(command.message_type.extension_name())
            {
                return jobs.send(ReportJob::Extension(command, negotiated));
            }
            return self.shared.invalid(Some(id)).await;
        };

        match command {
            BuiltinCommand::Turn(mut command) => {
                let invalid_author = command
                    .commit_author
                    .as_ref()
                    .is_some_and(|author| !author.is_valid());
                if invalid_author {
                    command.commit_author = None;
                }
                if let Some((request, read)) = self
                    .shared
                    .prepare(*command, &negotiated, files.attachments)
                    .await?
                {
                    if invalid_author {
                        self.shared
                            .warn(
                                "invalid_commit_author",
                                "The commit author is invalid. Git will use its own settings.",
                                Some(request.turn.clone()),
                                Some(id),
                            )
                            .await?;
                    }
                    self.start(request, read, negotiated)?;
                }
            }
            BuiltinCommand::Stop(command) => return self.stop(command).await,
            BuiltinCommand::Interrupt(command) => {
                return self.steer(context(&command), Steering::Interrupt, id).await;
            }
            BuiltinCommand::Message(command) => {
                return self.file_message(command, files, id).await;
            }
            BuiltinCommand::Notice(mut command) => {
                command
                    .notices
                    .retain(|note| filter.identity(note.id.as_str()).is_ok());
                return self
                    .steer(
                        TurnContext {
                            thread_id: command.thread_id,
                            turn_id: command.turn_id,
                        },
                        Steering::Input(AgentInput {
                            notices: command.notices,
                            ..Default::default()
                        }),
                        id,
                    )
                    .await;
            }
            BuiltinCommand::Settings(command) => {
                return self.settings(command.thread_id, command.choice, id).await;
            }
            BuiltinCommand::FileRead(command) => {
                return self
                    .file_reply(FileReadJob::Read(command), negotiated, jobs)
                    .await;
            }
            BuiltinCommand::FileDiff(command) => {
                return self
                    .file_reply(FileReadJob::Diff(command), negotiated, jobs)
                    .await;
            }
            BuiltinCommand::SkillRead(command)
                if negotiated.capabilities.contains(&KnownCapability::Skills) =>
            {
                return self
                    .file_reply(FileReadJob::Skill(command), negotiated, jobs)
                    .await;
            }
            BuiltinCommand::ReportRefresh(command)
                if allows_report(&command.report, &negotiated) =>
            {
                if filter.identity(id.as_str()).is_err() {
                    return self.shared.invalid(None).await;
                }
                return jobs.send(ReportJob::Refresh(command, negotiated));
            }
            BuiltinCommand::StatsRead(_) => {
                return jobs.send(ReportJob::Stats);
            }
            BuiltinCommand::UpdateCheck(_)
                if negotiated.capabilities.contains(&KnownCapability::Update) =>
            {
                return jobs.check(id);
            }
            _ => {
                let id = filter.identity(id.as_str()).is_ok().then_some(id);
                self.shared
                    .warn(
                        "command_unavailable",
                        "This runner does not provide the requested operation.",
                        None,
                        id,
                    )
                    .await?;
            }
        }
        Ok(())
    }

    async fn stop(&self, command: TurnControl) -> Result<(), Error> {
        let turn = context(&command);
        if self.shared.check_turn(&turn).is_err() {
            return self.shared.invalid(None).await;
        }
        if let Some(active) = self
            .active
            .get(&turn.thread_id)
            .filter(|active| active.id == turn.turn_id)
        {
            active.stop.send_replace(true);
            return Ok(());
        }
        if self.shared.read_only(&turn.thread_id).await? {
            self.shared.commands.resolved(&turn)?;
            return self
                .shared
                .read_only_warning(Some(command.command_id))
                .await;
        }
        if !self.shared.check_end_identity(&turn).await? {
            return self.shared.commands.resolved(&turn);
        }
        self.shared
            .finish(turn.clone(), End::Stopped, None, None)
            .await?;
        self.shared.commands.resolved(&turn)
    }

    pub(super) async fn steer(
        &self,
        turn: TurnContext,
        work: Steering,
        id: CommandId,
    ) -> Result<(), Error> {
        if self.shared.read_only(&turn.thread_id).await? {
            return self.shared.read_only_warning(Some(id)).await;
        }
        let work = Steered {
            command_id: id,
            work,
        };
        let warning = work.warning_id().cloned();
        let running = self.shared.turn_started(&turn).await;
        if let Some(active) = self
            .active
            .get(&turn.thread_id)
            .filter(|active| active.id == turn.turn_id)
            && active.intake.submit(work, running, *active.stop.borrow())?
        {
            return Ok(());
        }
        if let Some(id) = warning {
            self.shared.not_running(id).await?;
        }
        Ok(())
    }

    async fn settings(
        &self,
        thread: ThreadId,
        choice: AgentChoice,
        id: CommandId,
    ) -> Result<(), Error> {
        if self.shared.read_only(&thread).await? {
            return self.shared.read_only_warning(Some(id)).await;
        }
        let Some(active) = self.active.get(&thread) else {
            return Ok(());
        };
        let agent = self
            .shared
            .journal
            .inspect(|state| state.threads.get(&thread).and_then(|record| record.agent))
            .await;
        if agent.is_some_and(|agent| agent != choice.agent) {
            return self
                .shared
                .warn(
                    "agent_mismatch",
                    "The thread belongs to a different agent.",
                    None,
                    None,
                )
                .await;
        }
        let turn = TurnContext {
            thread_id: thread,
            turn_id: active.id.clone(),
        };
        self.steer(turn, Steering::Settings(choice), id).await
    }
}

impl Shared {
    pub(super) async fn read_only(&self, thread: &ThreadId) -> Result<bool, Error> {
        Ok(self
            .journal
            .inspect(|state| {
                state
                    .threads
                    .get(thread)
                    .is_some_and(|thread| thread.child_of.is_some())
            })
            .await)
    }

    pub(super) async fn invalid(&self, command: Option<CommandId>) -> Result<(), Error> {
        self.warn(
            "invalid_command",
            "The runner could not read or accept the command.",
            None,
            command,
        )
        .await
    }

    pub(super) async fn read_only_warning(&self, command: Option<CommandId>) -> Result<(), Error> {
        self.warn(
            "read_only_thread",
            "A subagent thread is read-only.",
            None,
            command,
        )
        .await
    }

    pub(super) async fn not_running(&self, command: CommandId) -> Result<(), Error> {
        self.warn(
            "turn_not_running",
            "The turn is not running.",
            None,
            Some(command),
        )
        .await
    }
}

fn context(command: &TurnControl) -> TurnContext {
    TurnContext {
        thread_id: command.thread_id.clone(),
        turn_id: command.turn_id.clone(),
    }
}
