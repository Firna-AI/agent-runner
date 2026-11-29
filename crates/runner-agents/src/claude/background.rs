//! Claude's task snapshots, Stop-hook note, and turn-wide wait deadline.

use std::collections::BTreeSet;
use std::time::Duration;

use tokio::time::Instant;

use super::wire::{HookInput, Task};

const WAIT_LIMIT: Duration = Duration::from_secs(30 * 24 * 60 * 60);

#[derive(Default)]
pub(super) struct Background {
    tasks: BTreeSet<String>,
    ambient: BTreeSet<String>,
    crons: BTreeSet<String>,
    named: BTreeSet<(Work, String)>,
    observed: bool,
    fresh_idle: bool,
    replied: bool,
    waiting: bool,
    deadline: Option<Instant>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Work {
    Task,
    Wake,
}

impl Background {
    pub(super) fn input(&mut self, member: bool) {
        if member && self.waiting && self.replied {
            self.deadline = Some(Instant::now() + WAIT_LIMIT);
        }
        self.activity();
        self.waiting = false;
    }

    pub(super) fn activity(&mut self) {
        self.replied = false;
        self.fresh_idle = false;
    }

    pub(super) fn result(&mut self) {
        self.replied = true;
        if self.live() || (self.observed && !self.fresh_idle) {
            self.waiting = true;
            self.deadline
                .get_or_insert_with(|| Instant::now() + WAIT_LIMIT);
        }
    }

    pub(super) fn waiting(&self) -> bool {
        self.waiting
    }

    pub(super) fn reply_finished(&self) -> bool {
        self.replied
    }

    pub(super) fn idle(&self) -> bool {
        self.replied && !self.live() && (!self.observed || self.fresh_idle)
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.deadline.filter(|_| self.replied)
    }

    pub(super) fn state(&mut self, state: &str) {
        match state {
            "idle" => self.fresh_idle = true,
            "running" | "requires_action" => self.activity(),
            _ => {}
        }
    }

    pub(super) fn tasks(&mut self, tasks: Vec<Task>) {
        let (ambient, live): (Vec<_>, Vec<_>) = tasks.into_iter().partition(|task| task.ambient);
        self.ambient = ambient.into_iter().map(|task| task.task_id).collect();
        let live: BTreeSet<_> = live.into_iter().map(|task| task.task_id).collect();
        if self
            .tasks
            .iter()
            .any(|id| !live.contains(id) && !self.ambient.contains(id))
        {
            self.fresh_idle = false;
        }
        self.tasks = live;
        self.observed |= self.live();
    }

    pub(super) fn note(&mut self, hook: HookInput) -> Option<String> {
        self.activity();
        self.crons = hook
            .session_crons
            .iter()
            .map(|cron| cron.id.clone())
            .collect();
        let mut lines = Vec::new();
        for task in hook.background_tasks {
            if matches!(task.status.as_str(), "running" | "pending")
                && !self.ambient.contains(&task.id)
            {
                self.tasks.insert(task.id.clone());
                if self.named.insert((Work::Task, task.id.clone())) {
                    lines.push(format!(
                        "- Task {}: {}",
                        task.id,
                        one_line(&task.description)
                    ));
                }
            }
        }
        self.observed |= self.live();
        for cron in hook.session_crons {
            if self.named.insert((Work::Wake, cron.id.clone())) {
                lines.push(format!(
                    "- Wake-up {} ({}): {}",
                    cron.id,
                    one_line(&cron.schedule),
                    one_line(&cron.prompt)
                ));
            }
        }
        if lines.is_empty() {
            return None;
        }
        Some(format!(
            "Background work still runs:\n{}\nThis turn stays open while the work runs, for up to 30 days from the first wait. A user message during a wait restarts the count. You get a notification when the work ends or a wake-up fires. Stop tasks and delete wake-ups that you do not need, then end your reply.",
            lines.join("\n")
        ))
    }

    fn live(&self) -> bool {
        !self.tasks.is_empty() || !self.crons.is_empty()
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
#[path = "_tests_/background_tests.rs"]
mod background_tests;
