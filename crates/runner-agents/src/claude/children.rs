//! Match Claude task and tool identities to read-only child runs.

use std::collections::BTreeMap;

use runner_core::protocol::turns::AgentChoice;
use runner_core::{AgentError, AgentEvent, ChildEvent, ChildId};

use super::output::Replies;
use super::wire::{Route, Task};
use crate::session::Output;

#[derive(Default)]
pub(super) struct Children {
    tasks: BTreeMap<String, Child>,
    by_tool: BTreeMap<String, String>,
}

pub(super) struct Child {
    pub(super) id: ChildId,
    pub(super) replies: Replies,
    run: Option<String>,
    ended: bool,
}

impl Children {
    pub(super) fn start(&mut self, task: Task, choice: &AgentChoice, output: &Output) {
        if task.ambient
            || (task.task_type.as_deref() != Some("local_agent") && task.subagent_type.is_none())
        {
            return;
        }
        let parent = task
            .parent_task_id
            .as_ref()
            .and_then(|id| self.tasks.get(id))
            .map(|child| child.id.clone());
        if let Some(tool) = task.tool_use_id {
            self.by_tool.insert(tool, task.task_id.clone());
        }
        self.open(
            task.task_id,
            task.run_id,
            parent,
            choice.clone(),
            task.description,
            output,
        );
    }

    pub(super) fn route(
        &mut self,
        route: &Route,
        choice: &AgentChoice,
        model: Option<&str>,
        output: &Output,
    ) -> Option<&mut Child> {
        let id = route.agent_id.clone().or_else(|| {
            self.by_tool
                .get(route.parent_tool_use_id.as_ref()?)
                .cloned()
        })?;
        if !self.tasks.contains_key(&id) {
            let mut choice = choice.clone();
            if let Some(model) = model {
                choice.model = model.to_owned();
            }
            self.open(id.clone(), None, None, choice, None, output);
        }
        self.tasks.get_mut(&id).filter(|child| !child.ended)
    }

    pub(super) fn finish(&mut self, task: &str, run: Option<&str>, failed: bool, output: &Output) {
        if let Some(child) = self.tasks.get_mut(task)
            && !child.ended
            && (run.is_none() || child.run.is_none() || child.run.as_deref() == run)
        {
            child.replies.finish(&output.reply(Some(&child.id)));
            child.ended = true;
            output.send(AgentEvent::Child(ChildEvent::Exited {
                id: child.id.clone(),
                error: failed.then_some(AgentError::Failed),
            }));
        }
    }

    fn open(
        &mut self,
        task: String,
        run: Option<String>,
        parent: Option<ChildId>,
        choice: AgentChoice,
        description: Option<String>,
        output: &Output,
    ) {
        if let Some(child) = self.tasks.get_mut(&task) {
            if child.run.is_none() || child.run == run {
                child.run = run;
                return;
            }
            self.finish(&task, None, false, output);
        }
        let id = ChildId(run.clone().unwrap_or_else(|| task.clone()));
        output.send(AgentEvent::Child(ChildEvent::Started {
            id: id.clone(),
            parent,
            choice,
            description,
        }));
        self.tasks.insert(
            task,
            Child {
                id,
                replies: Replies::default(),
                run,
                ended: false,
            },
        );
    }
}
