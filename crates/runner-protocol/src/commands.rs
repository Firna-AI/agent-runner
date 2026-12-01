//! Commands sent by the backend after the handshake.

use serde::{Deserialize, Serialize};

use crate::backend_tools::ToolResult;
use crate::command_budget::CommandClass;
use crate::extensions::ExtensionCommand;
use crate::files::AttachmentPut;
use crate::files::reads::{FileDiff, FileRead};
use crate::files::reports::ReportRefresh;
use crate::ids::CommandId;
use crate::optional_reports::SkillRead;
use crate::secrets::{SecretDeny, SecretGrant};
use crate::tagged::tagged_enum;
use crate::turns::{MessageCommand, NoticeCommand, SettingsCommand, TurnCommand, TurnControl};

/// A command with only its identity field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandIdentity {
    /// The command identity.
    pub command_id: CommandId,
}

tagged_enum! {
    /// Commands defined by the runner protocol.
    BuiltinCommand {
        /// Start a turn.
        Turn(Box<TurnCommand>) = "turn",
        /// Send another message to a running turn.
        Message(MessageCommand) = "message",
        /// End the current reply.
        Interrupt(TurnControl) = "interrupt",
        /// End the turn as stopped.
        Stop(TurnControl) = "stop",
        /// Change the choice for a running turn.
        Settings(SettingsCommand) = "settings",
        /// Send app notes to a running turn.
        Notice(NoticeCommand) = "notice",
        /// Upload one part of an attachment.
        AttachmentPut(AttachmentPut) = "attachment.put",
        /// Request a file's contents.
        FileRead(FileRead) = "files.read",
        /// Request a file's diff.
        FileDiff(FileDiff) = "files.diff",
        /// Request a fresh full report.
        ReportRefresh(ReportRefresh) = "report.refresh",
        /// Request a fresh resource sample.
        StatsRead(CommandIdentity) = "stats.read",
        /// Grant secret values for an approved run.
        SecretGrant(SecretGrant) = "secret.grant",
        /// Deny a secret request.
        SecretDeny(SecretDeny) = "secret.deny",
        /// Answer a backend tool invocation.
        ToolResult(ToolResult) = "tool.result",
        /// Check for a signed update now.
        UpdateCheck(CommandIdentity) = "update.check",
        /// Request the text of one skill.
        SkillRead(SkillRead) = "skill.read",
    }
}

/// A backend command, including a negotiated extension command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Command {
    /// A command defined by the runner protocol.
    Builtin(BuiltinCommand),
    /// A command defined by an extension.
    Extension(ExtensionCommand),
}

impl Command {
    /// Whether this command normally spends an ordinary slot.
    pub fn uses_command_budget(&self) -> bool {
        self.budget_class() == Some(CommandClass::Ordinary)
    }

    /// Whether this command spends a slot in the separate note allowance.
    pub fn uses_notice_budget(&self) -> bool {
        self.budget_class() == Some(CommandClass::Notice)
    }

    /// The allowance this command normally spends when both budgets are active.
    pub fn budget_class(&self) -> Option<CommandClass> {
        match self {
            Self::Builtin(BuiltinCommand::Notice(_)) => Some(CommandClass::Notice),
            Self::Builtin(
                BuiltinCommand::Stop(_)
                | BuiltinCommand::ToolResult(_)
                | BuiltinCommand::SecretGrant(_)
                | BuiltinCommand::SecretDeny(_),
            ) => None,
            _ => Some(CommandClass::Ordinary),
        }
    }
}
