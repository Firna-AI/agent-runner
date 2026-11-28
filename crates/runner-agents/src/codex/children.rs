//! Keep Codex subagent turns independent of the root App Server turn.

use std::collections::{BTreeMap, BTreeSet};

use runner_core::protocol::ids::MessageId;
use runner_core::protocol::turns::AgentChoice;
use runner_core::{AgentError, AgentEvent, ChildEvent, ChildId, ReplyOutput};
use uuid::Uuid;

use crate::session::Output;

use super::wire::responses::Thread;

#[derive(Default)]
pub(super) struct Children(BTreeMap<String, Child>);

struct Child {
    parent: String,
    model: Option<String>,
    description: Option<String>,
    runs: BTreeMap<String, Run>,
}

struct Run {
    id: ChildId,
    ended: bool,
    replies: BTreeSet<String>,
}

impl Children {
    pub(super) fn record(&mut self, thread: Thread) {
        if let Some(parent) = thread.parent_thread_id {
            self.register(thread.id, parent, thread.model, thread.preview);
        }
    }

    pub(super) fn register(
        &mut self,
        thread: String,
        parent: String,
        model: Option<String>,
        description: Option<String>,
    ) {
        if thread == parent {
            return;
        }
        self.0
            .entry(thread)
            .and_modify(|child| {
                if model.is_some() {
                    child.model.clone_from(&model);
                }
                if description.is_some() {
                    child.description.clone_from(&description);
                }
            })
            .or_insert_with(|| Child {
                parent,
                model,
                description,
                runs: BTreeMap::new(),
            });
    }

    pub(super) fn can_route(&self, thread: &str, turn: &str, root: &str) -> bool {
        self.0.get(thread).is_some_and(|child| {
            child.runs.contains_key(turn)
                || child.parent == root
                || self.parent_run(child).is_some()
        })
    }

    fn parent_run(&self, child: &Child) -> Option<&Run> {
        self.0
            .get(&child.parent)?
            .runs
            .values()
            .find(|run| !run.ended)
    }

    pub(super) fn run(
        &mut self,
        thread: &str,
        turn: &str,
        root: &str,
        choice: Option<&AgentChoice>,
        output: &Output,
    ) -> Option<ChildId> {
        let choice = choice?;
        let child = self.0.get(thread)?;
        if let Some(run) = child.runs.get(turn) {
            return (!run.ended).then(|| run.id.clone());
        }
        let parent = if child.parent == root {
            None
        } else {
            Some(self.parent_run(child)?.id.clone())
        };
        let child = self.0.get_mut(thread)?;
        let run = child.runs.entry(turn.to_owned()).or_insert_with(|| {
            let id = ChildId(Uuid::new_v4().to_string());
            let mut choice = choice.clone();
            if let Some(model) = &child.model {
                choice.model.clone_from(model);
            }
            output.send(AgentEvent::Child(ChildEvent::Started {
                id: id.clone(),
                parent,
                choice,
                description: child.description.clone(),
            }));
            Run {
                id,
                ended: false,
                replies: BTreeSet::new(),
            }
        });
        (!run.ended).then(|| run.id.clone())
    }

    pub(super) fn finish(&mut self, thread: &str, turn: &str, failed: bool, output: &Output) {
        if let Some(run) = self
            .0
            .get_mut(thread)
            .and_then(|child| child.runs.get_mut(turn))
            && !run.ended
        {
            run.ended = true;
            output.send(AgentEvent::Child(ChildEvent::Exited {
                id: run.id.clone(),
                error: failed.then_some(AgentError::Failed),
            }));
        }
    }

    pub(super) fn answer(
        &mut self,
        thread: &str,
        turn: &str,
        id: String,
        text: String,
        output: &Output,
    ) {
        let Some(run) = self
            .0
            .get_mut(thread)
            .and_then(|child| child.runs.get_mut(turn))
        else {
            return;
        };
        let Ok(message_id) = MessageId::new(id.clone()) else {
            return;
        };
        if run.replies.insert(id) {
            output.reply(Some(&run.id)).send(ReplyOutput::Completed {
                id: message_id,
                text,
                answers: Vec::new(),
            });
        }
    }
}
