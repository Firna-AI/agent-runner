//! Track writable backend turns and stream-local read-only child threads.

use std::collections::BTreeMap;

use runner_protocol::events::BuiltinEvent;
use runner_protocol::ids::{ThreadId, TurnId};
use runner_protocol::refusals::RefusalReason;
use runner_protocol::turn_events::{ThreadStarted, TurnContext};
use serde::{Deserialize, Serialize};

use crate::command::{CommandPreparation, ThreadCommand};

/// The last lifecycle state recorded for a known turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TurnStatus {
    /// The backend registered the turn through `turn` or `stop`.
    Sent,
    /// The runner reported that the turn started.
    Started,
    /// The receiver recorded the first end, including a refused end.
    Ended,
}

pub(crate) type Turns = BTreeMap<ThreadId, BTreeMap<TurnId, TurnStatus>>;

pub(crate) fn prepare_turn(
    turns: &mut Turns,
    command: &ThreadCommand,
) -> Option<CommandPreparation> {
    let turn = command.register_turn.as_ref()?;
    let status = if command.check_turn_only {
        turns
            .get(&command.thread_id)
            .and_then(|turns| turns.get(turn))
            .copied()
    } else {
        Some(
            *turns
                .entry(command.thread_id.clone())
                .or_default()
                .entry(turn.clone())
                .or_insert(TurnStatus::Sent),
        )
    };
    match status {
        Some(TurnStatus::Ended) => Some(CommandPreparation::TurnEnded),
        None => Some(CommandPreparation::TurnUnknown),
        _ => None,
    }
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct ChildThreads(Turns);

impl ChildThreads {
    pub(crate) fn contains_key(&self, thread: &ThreadId) -> bool {
        self.0.contains_key(thread)
    }

    pub(crate) fn get(&self, thread: &ThreadId) -> Option<&BTreeMap<TurnId, TurnStatus>> {
        self.0.get(thread)
    }

    pub(crate) fn accept(
        &mut self,
        turns: &mut Turns,
        event: &BuiltinEvent,
    ) -> Result<Option<TurnContext>, RefusalReason> {
        let turn = match event {
            BuiltinEvent::ThreadStarted(child) => {
                self.start_thread(turns, child)?;
                return Ok(None);
            }
            BuiltinEvent::TurnStarted(start) => {
                self.start_turn(turns, &start.turn)?;
                return Ok(None);
            }
            BuiltinEvent::TurnCompleted(end) => return self.accept_end(turns, &end.turn),
            BuiltinEvent::TurnFailed(end) => return self.accept_end(turns, &end.turn),
            BuiltinEvent::TurnThinking(turn) => turn,
            BuiltinEvent::AssistantDelta(event) => &event.turn,
            BuiltinEvent::AssistantCompleted(event) => &event.turn,
            BuiltinEvent::ToolUpdated(event) => &event.turn,
            BuiltinEvent::ToolDetailPart(event) => &event.turn,
            BuiltinEvent::NoticeRead(event) => &event.turn,
            BuiltinEvent::SecretRequest(event) => {
                self.require_known(turns, &event.thread_id, &event.turn_id)?;
                return Ok(None);
            }
            BuiltinEvent::ToolCall(event) => {
                self.require_known(turns, &event.thread_id, &event.turn_id)?;
                return Ok(None);
            }
            BuiltinEvent::RunnerWarning(event) => {
                if let Some(turn) = &event.turn_id {
                    let thread = event.thread_id.as_ref().ok_or(RefusalReason::Invalid)?;
                    self.require_known(turns, thread, turn)?;
                }
                return Ok(None);
            }
            BuiltinEvent::FileSnapshot(_)
            | BuiltinEvent::FilesChanged(_)
            | BuiltinEvent::FilesUnavailable(_)
            | BuiltinEvent::StatsUpdated(_)
            | BuiltinEvent::PortsUpdated(_)
            | BuiltinEvent::SkillsUpdated(_)
            | BuiltinEvent::RunnerReady => return Ok(None),
        };
        self.require_known(turns, &turn.thread_id, &turn.turn_id)?;
        Ok(None)
    }

    fn start_thread(&mut self, turns: &Turns, child: &ThreadStarted) -> Result<(), RefusalReason> {
        self.require_known(turns, &child.parent_thread_id, &child.parent_turn_id)?;
        if turns.contains_key(&child.thread_id) || self.contains_key(&child.thread_id) {
            return Err(RefusalReason::Invalid);
        }
        self.0.insert(child.thread_id.clone(), BTreeMap::new());
        Ok(())
    }

    fn start_turn(&mut self, turns: &mut Turns, turn: &TurnContext) -> Result<(), RefusalReason> {
        let status = if let Some(child) = self.0.get_mut(&turn.thread_id) {
            child
                .entry(turn.turn_id.clone())
                .or_insert(TurnStatus::Started)
        } else {
            self.status_mut(turns, turn)
                .ok_or(RefusalReason::TurnNotActive)?
        };
        if *status == TurnStatus::Sent {
            *status = TurnStatus::Started;
        }
        Ok(())
    }

    fn require_known(
        &self,
        turns: &Turns,
        thread: &ThreadId,
        turn: &TurnId,
    ) -> Result<(), RefusalReason> {
        if self
            .0
            .get(thread)
            .or_else(|| turns.get(thread))
            .is_some_and(|turns| turns.contains_key(turn))
        {
            Ok(())
        } else {
            Err(RefusalReason::TurnNotActive)
        }
    }

    fn status_mut<'a>(
        &'a mut self,
        turns: &'a mut Turns,
        turn: &TurnContext,
    ) -> Option<&'a mut TurnStatus> {
        self.0
            .get_mut(&turn.thread_id)
            .or_else(|| turns.get_mut(&turn.thread_id))?
            .get_mut(&turn.turn_id)
    }

    fn accept_end(
        &mut self,
        turns: &mut Turns,
        turn: &TurnContext,
    ) -> Result<Option<TurnContext>, RefusalReason> {
        self.require_known(turns, &turn.thread_id, &turn.turn_id)?;
        Ok(self.end(turns, turn).then(|| turn.clone()))
    }

    pub(crate) fn end(&mut self, turns: &mut Turns, turn: &TurnContext) -> bool {
        let Some(status) = self.status_mut(turns, turn) else {
            return false;
        };
        if *status == TurnStatus::Ended {
            return false;
        }
        *status = TurnStatus::Ended;
        true
    }
}
