//! Validate welcome and track what the backend accepted on this link.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use runner_protocol::backend_tools::BackendTool;
use runner_protocol::codec::{self, Message};
use runner_protocol::command_budget::CommandClass;
use runner_protocol::events::{BuiltinEvent, Event};
use runner_protocol::extensions::ExtensionName;
use runner_protocol::handshake::{AgentOffer, Capability, Hello, KnownCapability, Welcome};
use runner_protocol::ids::StreamId;
use runner_protocol::replies::Reply;
use runner_protocol::stop::StopCancelResult;
use runner_transport::Transport;
use tokio::sync::{Semaphore, mpsc, watch};

use crate::error::Error;
use crate::secrets::SECRET_TOOL;

use super::command::repair_frame;

/// Send this connection's hello and decode the backend's welcome.
pub(super) async fn handshake(
    transport: &dyn Transport,
    hello: &Hello,
) -> Result<(Welcome, bool), Error> {
    transport.send(&Message::Hello(hello.clone())).await?;
    let frame = repair_frame(transport.receive().await?.ok_or(Error::Disconnected)?)?;
    match codec::decode_welcome(frame.as_bytes()) {
        Ok(Some(welcome)) => Ok(welcome.into_accepted()),
        Ok(None) => Err(Error::Welcome),
        Err(source) => Err(runner_transport::error::Error::Protocol { source }.into()),
    }
}

pub(crate) struct Negotiated {
    pub(crate) stream: StreamId,
    pub(crate) offers: Arc<[AgentOffer]>,
    pub(crate) capabilities: Vec<KnownCapability>,
    pub(crate) extensions: Vec<ExtensionName>,
    pub(crate) tools: Arc<[BackendTool]>,
    pub(crate) dropped_tools: bool,
    pub(super) renews_commands: bool,
    pub(super) renews_notices: bool,
    pub(super) stop_cancel: bool,
    pub(crate) replies: mpsc::Sender<PendingReply>,
    pub(super) stop_results: mpsc::Sender<StopCancelResult>,
    pub(crate) reply_slots: Semaphore,
    open: AtomicBool,
}

impl Negotiated {
    pub(crate) fn new(
        hello: &Hello,
        mut welcome: Welcome,
        dropped_tools: bool,
        replies: mpsc::Sender<PendingReply>,
        stop_results: mpsc::Sender<StopCancelResult>,
    ) -> Result<Self, Error> {
        if welcome.stream_id != hello.stream_id
            || welcome.protocol_version != hello.protocol_version
            || (welcome.command_budget.is_some() && welcome.command_budget != hello.command_budget)
            || (welcome.notice_budget.is_some() && welcome.notice_budget != hello.notice_budget)
            || (welcome.stop_cancel.is_some() && hello.stop_cancel.is_none())
            || !welcome
                .accepted_protocol_versions
                .contains(&hello.protocol_version)
            || welcome
                .extensions
                .iter()
                .any(|name| !hello.extensions.contains(name))
            || welcome
                .capabilities
                .iter()
                .any(|capability| !hello.capabilities.contains(capability))
        {
            return Err(Error::Welcome);
        }
        let tool_count = welcome.tools.len();
        welcome
            .tools
            .retain(|tool| tool.name.as_str() != SECRET_TOOL);
        let dropped_tools = dropped_tools || welcome.tools.len() != tool_count;
        Ok(Self {
            stream: welcome.stream_id,
            offers: hello.agents.clone().into(),
            capabilities: welcome
                .capabilities
                .into_iter()
                .filter_map(|capability| match capability {
                    Capability::Known(capability) => Some(capability),
                    Capability::Unknown(_) => None,
                })
                .collect(),
            extensions: welcome.extensions,
            tools: welcome.tools.into(),
            dropped_tools,
            renews_commands: welcome.command_budget.is_some(),
            renews_notices: welcome.notice_budget.is_some(),
            stop_cancel: welcome.stop_cancel.is_some(),
            replies,
            stop_results,
            reply_slots: Semaphore::new(4),
            open: AtomicBool::new(true),
        })
    }

    pub(super) fn credit(&self, class: CommandClass) -> Option<CommandClass> {
        match class {
            CommandClass::Notice if self.renews_notices => Some(CommandClass::Notice),
            _ if self.renews_commands => Some(CommandClass::Ordinary),
            _ => None,
        }
    }

    pub(crate) fn active(&self, name: &str) -> bool {
        self.extensions
            .iter()
            .any(|extension| extension.as_str() == name)
    }

    pub(crate) fn allows(&self, event: &Event) -> bool {
        match event {
            Event::Extension(event) => self.active(event.message_type.extension_name()),
            Event::Builtin(BuiltinEvent::PortsUpdated(_)) => {
                self.capabilities.contains(&KnownCapability::Ports)
            }
            Event::Builtin(BuiltinEvent::SkillsUpdated(_)) => {
                self.capabilities.contains(&KnownCapability::Skills)
            }
            _ => true,
        }
    }

    pub(crate) fn open(&self) -> bool {
        self.open.load(Ordering::Acquire)
    }
}

pub(super) struct Replies {
    pub(super) commands: mpsc::Receiver<PendingReply>,
    pub(super) stops: mpsc::Receiver<StopCancelResult>,
}

pub(super) struct Scope(pub(super) Arc<Negotiated>);

impl Drop for Scope {
    fn drop(&mut self) {
        self.0.open.store(false, Ordering::Release);
        self.0.reply_slots.close();
    }
}

pub(crate) struct ReplyActivity(watch::Sender<usize>);

impl ReplyActivity {
    pub(crate) fn begin(pending: &watch::Sender<usize>) -> Self {
        pending.send_modify(|count| *count += 1);
        Self(pending.clone())
    }

    pub(crate) fn with_reply(self, reply: Reply) -> PendingReply {
        PendingReply {
            reply,
            activity: self,
        }
    }
}

impl Drop for ReplyActivity {
    fn drop(&mut self) {
        self.0.send_modify(|count| *count -= 1);
    }
}

pub(crate) struct PendingReply {
    reply: Reply,
    activity: ReplyActivity,
}

impl PendingReply {
    pub(super) async fn send(self, transport: &dyn Transport) -> Result<(), Error> {
        let Self { reply, activity } = self;
        transport.send(&Message::Reply(reply)).await?;
        drop(activity);
        Ok(())
    }
}
