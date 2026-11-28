//! A process task owns provider state, writes, and priority shutdown.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use runner_core::protocol::ids::{MessageId, NoticeId};
use runner_core::protocol::turns::AgentChoice;
use runner_core::{
    AgentClose, AgentError, AgentEvent, AgentInput, AgentSession, ChildEvent, ChildId,
    InputDisposition, ReplyOutput, async_trait,
};
use tokio::sync::{Mutex, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::process::{Pipe, Process};

pub(crate) enum Request {
    Input(
        AgentInput,
        oneshot::Sender<Result<InputDisposition, AgentError>>,
    ),
    Interrupt(oneshot::Sender<Result<Vec<MessageId>, AgentError>>),
    Settings(AgentChoice, oneshot::Sender<Result<(), AgentError>>),
}

pub(crate) type Requests = mpsc::UnboundedReceiver<Request>;

struct Event {
    result: Result<AgentEvent, AgentError>,
    input_generation: u64,
}

pub(crate) struct Output {
    events: mpsc::UnboundedSender<Event>,
    input_generation: Arc<AtomicU64>,
}

pub(crate) struct ReplySink<'a> {
    output: &'a Output,
    child: Option<&'a ChildId>,
}

impl ReplySink<'_> {
    pub(crate) fn is_parent(&self) -> bool {
        self.child.is_none()
    }

    pub(crate) fn send(&self, output: ReplyOutput) {
        self.output.send(match self.child {
            Some(child) => AgentEvent::Child(ChildEvent::Output {
                id: child.clone(),
                output,
            }),
            None => AgentEvent::Output(output),
        });
    }
}

impl Output {
    pub(crate) fn send(&self, event: AgentEvent) {
        self.publish(Ok(event));
    }

    pub(crate) fn reply<'a>(&'a self, child: Option<&'a ChildId>) -> ReplySink<'a> {
        ReplySink {
            output: self,
            child,
        }
    }

    pub(crate) fn input_started(&self) {
        self.input_generation.fetch_add(1, Ordering::Relaxed);
    }

    fn publish(&self, result: Result<AgentEvent, AgentError>) {
        let _ = self.events.send(Event {
            result,
            input_generation: self.input_generation.load(Ordering::Relaxed),
        });
    }
}

#[async_trait]
pub(crate) trait Provider: Send {
    async fn run(
        &mut self,
        pipe: &mut Pipe,
        requests: Requests,
        output: &Output,
    ) -> Result<(), AgentError>;

    fn flush_completed(&mut self, _output: &Output) {}
}

pub(crate) struct Session {
    requests: mpsc::UnboundedSender<Request>,
    events: Mutex<mpsc::UnboundedReceiver<Event>>,
    input_generation: Arc<AtomicU64>,
    stop: watch::Sender<bool>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl Session {
    pub(crate) fn launch(
        mut process: Process,
        mut provider: Box<dyn Provider>,
    ) -> Box<dyn AgentSession> {
        let (requests, inbox) = mpsc::unbounded_channel();
        let (send, events) = mpsc::unbounded_channel();
        let (stop, mut stopped) = watch::channel(false);
        let input_generation = Arc::new(AtomicU64::new(0));
        let output = Output {
            events: send,
            input_generation: input_generation.clone(),
        };
        let task = tokio::spawn(async move {
            let result = tokio::select! {
                biased;
                _ = stopped.wait_for(|value| *value) => Ok(()),
                result = provider.run(&mut process.pipe, inbox, &output) => result,
            };
            provider.flush_completed(&output);
            if let Err(error) = result {
                output.publish(Err(error));
            }
            process.close().await;
        });
        Box::new(Self {
            requests,
            events: Mutex::new(events),
            input_generation,
            stop,
            task: Mutex::new(Some(task)),
        })
    }

    async fn request<T>(
        &self,
        request: impl FnOnce(oneshot::Sender<Result<T, AgentError>>) -> Request + Send,
    ) -> Result<T, AgentError> {
        let (send, reply) = oneshot::channel();
        self.requests
            .send(request(send))
            .or(Err(AgentError::Failed))?;
        reply.await.or(Err(AgentError::Failed))?
    }
}

#[async_trait]
impl AgentSession for Session {
    async fn input(&self, input: &AgentInput) -> Result<InputDisposition, AgentError> {
        self.request(|reply| Request::Input(input.clone(), reply))
            .await
    }

    async fn interrupt(&self) -> Result<Vec<MessageId>, AgentError> {
        self.request(Request::Interrupt).await
    }

    async fn settings(&self, choice: &AgentChoice) -> Result<(), AgentError> {
        self.request(|reply| Request::Settings(choice.clone(), reply))
            .await
    }

    async fn next(&self) -> Result<Option<AgentEvent>, AgentError> {
        let mut events = self.events.lock().await;
        while let Some(event) = events.recv().await {
            if matches!(event.result, Ok(AgentEvent::Idle))
                && event.input_generation != self.input_generation.load(Ordering::Relaxed)
            {
                continue;
            }
            return event.result.map(Some);
        }
        Ok(None)
    }

    async fn close(&self) -> Vec<NoticeId> {
        self.close_with_output().await.notices
    }

    async fn close_with_output(&self) -> AgentClose {
        self.stop.send_replace(true);
        {
            let mut task = self.task.lock().await;
            if let Some(join) = task.as_mut() {
                let _ = join.await;
            }
            task.take();
        }
        let mut events = self.events.lock().await;
        let mut closed = AgentClose::default();
        while let Ok(event) = events.try_recv() {
            match event.result {
                Ok(AgentEvent::NoticesRead(ids)) => closed.notices.extend(ids),
                Ok(AgentEvent::Output(reply @ ReplyOutput::Completed { .. })) => {
                    closed.replies.push(reply);
                }
                _ => {}
            }
        }
        closed
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop.send_replace(true);
    }
}
