//! Driver contracts for one process per turn and saved provider conversations.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use runner_protocol::backend_tools::BackendTool;
use runner_protocol::credentials::{TurnCredential, TurnLoginKind};
use runner_protocol::handshake::AgentOffer;
use runner_protocol::ids::{CommandId, MessageId, NoticeId};
use runner_protocol::machine_login::MachineLogin;
use runner_protocol::tool_details::AgentTool;
use runner_protocol::turn_events::{TurnContext, TurnEndReason};
use runner_protocol::turns::{Agent, AgentChoice, CommitAuthor, McpServer, Notice, UserMessage};
use serde::{Deserialize, Serialize};

use crate::error::AgentError;
use crate::file_service::{CodexSkillInput, ResolvedAttachment};
use crate::secrets::RunnerMcp;
use crate::settings::AgentSettings;

/// Starts agent sessions. A cancelled start must tear down any partial process.
#[async_trait]
pub trait AgentDriver: Send + Sync {
    /// List the agents and login kinds this driver can start.
    /// The runtime reads these offers for each `hello` and uses that `hello`
    /// to admit turns on its connection. For a machine turn, it also reads
    /// the current offers to check `loggedIn`.
    fn offers(&self) -> Vec<AgentOffer>;
    /// Refresh the machine login when this driver supports it for the agent.
    /// The runtime keeps machine login status only for Claude.
    async fn check_machine_login(&self, _agent: Agent) -> Option<MachineLogin> {
        None
    }
    /// Start a turn, resuming the saved conversation when present.
    async fn start(&self, request: AgentStart) -> Result<Box<dyn AgentSession>, AgentError>;
}

/// One agent process and its ordered input and output.
#[async_trait]
pub trait AgentSession: Send + Sync {
    /// Deliver input or indicate that it must wait for `InputReady` or `Idle`.
    /// The session must leave deferred input untouched.
    /// Hold notes offered between replies for the next user input.
    /// Report consumption with `AgentEvent::InputConsumed` and the same command ID.
    async fn input(
        &self,
        command_id: &CommandId,
        input: &AgentInput,
    ) -> Result<InputDisposition, AgentError>;
    /// Interrupt the current reply while retaining the conversation.
    /// Return the message IDs still queued in the agent and the command IDs
    /// of accepted inputs returned unconsumed, each in input order.
    /// Report replies for retained messages through `AgentEvent::InputsAnswered`.
    async fn interrupt(&self) -> Result<(Vec<MessageId>, Vec<CommandId>), AgentError>;
    /// Apply the choice now or at the start of the next reply.
    async fn settings(&self, choice: &AgentChoice) -> Result<(), AgentError>;
    /// Return the next output. A cancelled call leaves pending output readable.
    async fn next(&self) -> Result<Option<AgentEvent>, AgentError>;
    /// Signal shutdown, wait for the agent and its children, and return queued events.
    /// Process drivers stop first and kill processes still alive after five seconds.
    /// Dropping a session must also arrange teardown after a cancelled run.
    async fn close(&self) -> AgentClose;
}

/// Output from a closed session that can be saved before the turn ends.
#[derive(Default)]
pub struct AgentClose {
    /// Every event that has yet to be yielded, in queue order.
    pub events: Vec<AgentEvent>,
    /// Commands for accepted inputs returned unconsumed, in input order.
    pub unconsumed: Vec<CommandId>,
}

/// Information supplied to a driver when a turn starts.
pub struct AgentStart {
    /// The runner's thread and turn IDs.
    pub turn: TurnContext,
    /// The initial agent choice.
    pub choice: AgentChoice,
    /// The first message and any app notes for it.
    pub initial: AgentInput,
    /// The session to resume or fork.
    pub conversation: Option<Conversation>,
    /// The saved instructions of the thread.
    pub instructions: Option<String>,
    /// The requested Git author and committer.
    pub commit_author: Option<CommitAuthor>,
    /// The MCP servers supplied for this turn.
    pub mcp_servers: BTreeMap<String, McpServer>,
    /// The backend tools negotiated on this connection.
    pub tools: Arc<[BackendTool]>,
    /// Launch settings and process-local authentication for the runner server.
    pub runner_mcp: RunnerMcp,
    /// The credential held in memory for the session.
    pub credential: TurnCredential,
    /// Program and input settings.
    pub settings: Arc<AgentSettings>,
    /// Extra Claude discovery root for the duration of this turn, when supplied.
    pub skill_directory: Option<PathBuf>,
}

/// A message, its attachments, and notes in provider input order.
#[derive(Clone, Default)]
pub struct AgentInput {
    /// The user message, if this input contains one.
    pub message: Option<UserMessage>,
    /// The checked files for this message, in prompt order.
    pub attachments: Vec<ResolvedAttachment>,
    /// The Codex skills selected by the message, in invocation order.
    pub codex_skills: Option<Vec<CodexSkillInput>>,
    /// App notes presented after the message and attachments.
    pub notices: Vec<Notice>,
}

/// Whether the session has taken an input from the runner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputDisposition {
    /// The driver holds the input until the agent consumes it or the driver returns it.
    Accepted,
    /// The runner must keep this input in its ordered queue.
    Deferred,
}

/// The persisted, non-credential reference to a provider conversation.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conversation {
    /// Opaque reference understood by the driver.
    pub reference: String,
    /// The login kind used for this conversation, for resume or fork.
    pub login_kind: TurnLoginKind,
}

/// Provider output whose thread and turn identity the core supplies.
pub enum ReplyOutput {
    /// The agent is thinking.
    Thinking,
    /// New text of a reply.
    Delta {
        /// The logical reply ID shared by its chunks and completion.
        id: MessageId,
        /// Raw provider text for the output filter.
        text: String,
    },
    /// The full text and the inputs answered by a reply.
    Completed {
        /// The logical reply ID.
        id: MessageId,
        /// Raw complete reply text.
        text: String,
        /// The user inputs that this reply answers, in prompt order.
        answers: Vec<MessageId>,
    },
    /// A tool call began or changed.
    Tool(AgentTool),
}

/// One provider event, independent of the provider's wire representation.
pub enum AgentEvent {
    /// Output of the parent turn.
    Output(ReplyOutput),
    /// Save a provider conversation for a later process.
    Conversation(Conversation),
    /// The agent consumed an offered input, even if its input call is still pending.
    InputConsumed {
        /// The command that offered the input, or `None` for the initial prompt.
        command_id: Option<CommandId>,
        /// The app notes consumed with this input.
        notices: Vec<NoticeId>,
    },
    /// The session finished replying to these user inputs, including replies with no text.
    InputsAnswered(Vec<MessageId>),
    /// Retry any deferred input in order.
    InputReady,
    /// The session is idle and can finish if no user message waits.
    Idle,
    /// The provider completed the turn with an explicit end reason.
    Finished(TurnEndReason),
    /// An event of a read-only subagent thread.
    Child(ChildEvent),
}

/// An opaque child-run identity local to the parent session.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ChildId(pub String);

/// Output or lifecycle of a subagent run.
pub enum ChildEvent {
    /// A child run started.
    Started {
        /// The driver's identity for this child run.
        id: ChildId,
        /// The enclosing child, or `None` for a child of the turn.
        parent: Option<ChildId>,
        /// The child agent and model.
        choice: AgentChoice,
        /// Optional description of the work.
        description: Option<String>,
    },
    /// Output from a child.
    Output {
        /// The child's identity in the provider session.
        id: ChildId,
        /// The child reply or tool update.
        output: ReplyOutput,
    },
    /// The provider reports that the child exited.
    Exited {
        /// The child's identity in the provider session.
        id: ChildId,
        /// The failure, when the child failed.
        error: Option<AgentError>,
    },
}
