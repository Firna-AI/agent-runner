//! Route App Server notifications to their root or child turn.

use runner_core::protocol::ids::MessageId;
use runner_core::{AgentError, ReplyOutput};

use crate::session::Output;

use super::children::Children;
use super::pending::Pending;
use super::root::Root;
use super::tools;
use super::wire::Notification;
use super::wire::notifications::{
    CollabAgentTool, ItemNotification, SubAgentActivityKind, ThreadItem, TurnNotification,
};
use super::wire::responses::TurnStatus;

#[derive(Default)]
pub(super) struct Events {
    pub(super) root: Root,
    children: Children,
    pending: Pending,
}

impl Events {
    pub(super) fn notify(
        &mut self,
        event: Notification,
        output: &Output,
    ) -> Result<(), AgentError> {
        let root = &self.root.thread;
        if let Some((thread, turn)) = event.turn_key()
            && thread != root
            && (self.root.choice.is_none() || !self.children.can_route(thread, turn, root))
        {
            self.pending
                .push((thread.to_owned(), turn.to_owned()), event);
            return Ok(());
        }
        self.apply(event, output)?;
        if self.root.choice.is_some() {
            while let Some(event) = self
                .pending
                .next(|thread, turn| self.children.can_route(thread, turn, &self.root.thread))
            {
                self.apply(event, output)?;
            }
        }
        Ok(())
    }

    fn apply(&mut self, event: Notification, output: &Output) -> Result<(), AgentError> {
        match event {
            Notification::ThreadStarted(event) => self.children.record(event.thread),
            Notification::TurnStarted(event) => {
                if self.root.matches(&event.thread_id, &event.turn.id) {
                    self.root.started(event.turn);
                } else {
                    self.children.run(
                        &event.thread_id,
                        &event.turn.id,
                        &self.root.thread,
                        self.root.choice.as_ref(),
                        output,
                    );
                }
            }
            Notification::TurnCompleted(event) => self.complete(event, output)?,
            Notification::ItemStarted(event) => self.item(event, false, output),
            Notification::ItemCompleted(event) => self.item(event, true, output),
            Notification::TextDelta(event) => {
                if let Ok(id) = MessageId::new(event.item_id) {
                    self.reply(
                        &event.thread_id,
                        &event.turn_id,
                        ReplyOutput::Delta {
                            id,
                            text: event.delta,
                        },
                        output,
                    );
                }
            }
            Notification::Thinking(event) => self.reply(
                &event.thread_id,
                &event.turn_id,
                ReplyOutput::Thinking,
                output,
            ),
            Notification::Error(event)
                if !event.will_retry && self.root.matches(&event.thread_id, &event.turn_id) =>
            {
                return Err(AgentError::Failed);
            }
            _ => {}
        }
        Ok(())
    }

    fn complete(&mut self, event: TurnNotification, output: &Output) -> Result<(), AgentError> {
        if self.root.matches(&event.thread_id, &event.turn.id) {
            if event.turn.status == TurnStatus::Failed {
                return Err(AgentError::Failed);
            }
            if event.turn.status != TurnStatus::InProgress {
                self.root.idle(output);
            }
        } else if event.turn.status != TurnStatus::InProgress {
            self.children.run(
                &event.thread_id,
                &event.turn.id,
                &self.root.thread,
                self.root.choice.as_ref(),
                output,
            );
            self.children.finish(
                &event.thread_id,
                &event.turn.id,
                event.turn.status == TurnStatus::Failed,
                output,
            );
        }
        Ok(())
    }

    fn item(&mut self, frame: ItemNotification, completed: bool, output: &Output) {
        let ItemNotification {
            thread_id,
            turn_id,
            item,
        } = frame;
        let root = self.root.matches(&thread_id, &turn_id);
        let child = if root {
            None
        } else {
            self.children.run(
                &thread_id,
                &turn_id,
                &self.root.thread,
                self.root.choice.as_ref(),
                output,
            )
        };
        if !root && child.is_none() {
            return;
        }
        match &item {
            ThreadItem::CollabAgentToolCall {
                tool: CollabAgentTool::SpawnAgent | CollabAgentTool::ResumeAgent,
                sender_thread_id,
                receiver_thread_ids,
                model,
                prompt,
                ..
            } => {
                for receiver in receiver_thread_ids {
                    self.children.register(
                        receiver.clone(),
                        sender_thread_id.clone(),
                        model.clone(),
                        prompt.clone(),
                    );
                }
            }
            ThreadItem::SubAgentActivity {
                agent_thread_id,
                kind: SubAgentActivityKind::Started,
                model,
            } => {
                self.children.register(
                    agent_thread_id.clone(),
                    thread_id.clone(),
                    model.clone(),
                    None,
                );
            }
            _ => {}
        }
        match item {
            ThreadItem::UserMessage {
                client_id: Some(id),
            } if root && completed => self.root.receipt(&id, output),
            ThreadItem::AgentMessage { id, text } if completed && root => {
                self.root.answer(id, text, output)
            }
            ThreadItem::AgentMessage { id, text } if completed => {
                self.children.answer(&thread_id, &turn_id, id, text, output)
            }
            item => {
                if let Some(tool) = tools::item(item, completed) {
                    output.reply(child.as_ref()).send(ReplyOutput::Tool(tool));
                }
            }
        }
    }

    fn reply(&mut self, thread: &str, turn: &str, reply: ReplyOutput, output: &Output) {
        if self.root.matches(thread, turn) {
            output.reply(None).send(reply);
        } else if let Some(child) = self.children.run(
            thread,
            turn,
            &self.root.thread,
            self.root.choice.as_ref(),
            output,
        ) {
            output.reply(Some(&child)).send(reply);
        }
    }
}
