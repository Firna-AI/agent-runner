//! A process task owns provider state, writes, and priority shutdown.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use runner_core::protocol::ids::{CommandId, MessageId};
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
        CommandId,
        AgentInput,
        oneshot::Sender<Result<InputDisposition, AgentError>>,
    ),
    Interrupt(oneshot::Sender<Result<InterruptReceipt, AgentError>>),
    Settings(AgentChoice, oneshot::Sender<Result<(), AgentError>>),
}

pub(crate) type Requests = mpsc::UnboundedReceiver<Request>;
pub(crate) type InterruptReceipt = (Vec<MessageId>, Vec<CommandId>);

struct Event {
    result: Result<AgentEvent, AgentError>,
    input_generation: u64,
}

pub(crate) struct Output {
    events: mpsc::UnboundedSender<Event>,
    input_generation: Arc<AtomicU64>,
    interrupted_inputs: Arc<Mutex<Vec<CommandId>>>,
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

    pub(crate) async fn interrupt_reply(
        &self,
        reply: oneshot::Sender<Result<InterruptReceipt, AgentError>>,
        receipt: Result<InterruptReceipt, AgentError>,
    ) {
        if let Ok((_, unconsumed)) = &receipt
            && !unconsumed.is_empty()
        {
            self.interrupted_inputs
                .lock()
                .await
                .extend(unconsumed.iter().cloned());
        }
        let _ = reply.send(receipt);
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

    fn finish(&mut self, output: &Output) -> Vec<CommandId>;
}

pub(crate) struct Session {
    requests: mpsc::UnboundedSender<Request>,
    request_error: watch::Receiver<Option<AgentError>>,
    events: Mutex<mpsc::UnboundedReceiver<Event>>,
    input_generation: Arc<AtomicU64>,
    interrupted_inputs: Arc<Mutex<Vec<CommandId>>>,
    stop: watch::Sender<bool>,
    task: Mutex<Option<JoinHandle<Vec<CommandId>>>>,
}

impl Session {
    pub(crate) fn launch(
        mut process: Process,
        mut provider: Box<dyn Provider>,
    ) -> Box<dyn AgentSession> {
        let (requests, inbox) = mpsc::unbounded_channel();
        let (ended, request_error) = watch::channel(None);
        let (send, events) = mpsc::unbounded_channel();
        let (stop, mut stopped) = watch::channel(false);
        let input_generation = Arc::new(AtomicU64::new(0));
        let interrupted_inputs = Arc::new(Mutex::new(Vec::new()));
        let output = Output {
            events: send,
            input_generation: input_generation.clone(),
            interrupted_inputs: interrupted_inputs.clone(),
        };
        let task = tokio::spawn(async move {
            let result = tokio::select! {
                biased;
                _ = stopped.wait_for(|value| *value) => Ok(()),
                result = provider.run(&mut process.pipe, inbox, &output) => result,
            };
            ended.send_replace(Some(result.err().unwrap_or(AgentError::Failed)));
            let unconsumed = provider.finish(&output);
            if let Err(error) = result {
                output.publish(Err(error));
            }
            process.close().await;
            unconsumed
        });
        Box::new(Self {
            requests,
            request_error,
            events: Mutex::new(events),
            input_generation,
            interrupted_inputs,
            stop,
            task: Mutex::new(Some(task)),
        })
    }

    async fn request<T>(
        &self,
        request: impl FnOnce(oneshot::Sender<Result<T, AgentError>>) -> Request + Send,
    ) -> Result<T, AgentError> {
        let (send, reply) = oneshot::channel();
        if self.requests.send(request(send)).is_ok()
            && let Ok(result) = reply.await
        {
            return result;
        }
        let mut request_error = self.request_error.clone();
        let error = request_error
            .wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|error| *error)
            .unwrap_or(AgentError::Failed);
        Err(error)
    }
}

#[async_trait]
impl AgentSession for Session {
    async fn input(
        &self,
        id: &CommandId,
        input: &AgentInput,
    ) -> Result<InputDisposition, AgentError> {
        self.request(|reply| Request::Input(id.clone(), input.clone(), reply))
            .await
    }

    async fn interrupt(&self) -> Result<InterruptReceipt, AgentError> {
        let receipt = self.request(Request::Interrupt).await?;
        let (_, unconsumed) = &receipt;
        self.interrupted_inputs
            .lock()
            .await
            .retain(|id| !unconsumed.contains(id));
        Ok(receipt)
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

    async fn close(&self) -> AgentClose {
        self.stop.send_replace(true);
        let mut events = self.events.lock().await;
        let mut unconsumed = {
            let mut task = self.task.lock().await;
            let unconsumed = match task.as_mut() {
                Some(join) => join.await.unwrap_or_default(),
                None => Vec::new(),
            };
            task.take();
            unconsumed
        };
        let mut returned = self.interrupted_inputs.lock().await;
        returned.append(&mut unconsumed);
        let mut queued = Vec::new();
        while let Ok(event) = events.try_recv() {
            if let Ok(event) = event.result {
                queued.push(event);
            }
        }
        AgentClose {
            events: queued,
            unconsumed: std::mem::take(&mut *returned),
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop.send_replace(true);
    }
}
