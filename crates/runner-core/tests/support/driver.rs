//! A driver whose start, input, exit, and events are controlled by a test.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use runner_core::protocol::handshake::AgentOffer;
use runner_core::protocol::ids::{CommandId, MessageId, NoticeId};
use runner_core::protocol::turns::AgentChoice;
use runner_core::{
    AgentClose, AgentDriver, AgentError, AgentEvent, AgentInput, AgentSession, AgentStart,
    FakeDriver, InputDisposition, async_trait,
};
use tokio::sync::{Mutex, mpsc, oneshot};

use super::bounded;

pub(crate) struct ScriptedDriver(mpsc::UnboundedSender<Start>);

pub(crate) struct Start {
    pub(crate) request: AgentStart,
    resolve: oneshot::Sender<Result<Session, AgentError>>,
}

pub(crate) enum Call {
    Input(AgentInput, InputDisposition),
    Settings(AgentChoice),
    Interrupt,
    Close,
}

pub(crate) struct AgentPeer {
    output: mpsc::UnboundedSender<AgentEvent>,
    calls: mpsc::UnboundedReceiver<Call>,
    deferred: Arc<AtomicBool>,
    final_events: Arc<Mutex<Vec<AgentEvent>>>,
    held_input: Arc<Mutex<Option<HeldInput>>>,
    interrupt: Arc<Mutex<InterruptReceipt>>,
    unconsumed_on_close: Arc<Mutex<Vec<CommandId>>>,
}

struct Session {
    output: Mutex<mpsc::UnboundedReceiver<AgentEvent>>,
    calls: mpsc::UnboundedSender<Call>,
    deferred: Arc<AtomicBool>,
    final_events: Arc<Mutex<Vec<AgentEvent>>>,
    held_input: Arc<Mutex<Option<HeldInput>>>,
    interrupt: Arc<Mutex<InterruptReceipt>>,
    unconsumed_on_close: Arc<Mutex<Vec<CommandId>>>,
}

type HeldInput = oneshot::Receiver<Result<InputDisposition, AgentError>>;
type InterruptReceipt = (Vec<MessageId>, Vec<CommandId>);

impl ScriptedDriver {
    pub(crate) fn new() -> (Arc<Self>, mpsc::UnboundedReceiver<Start>) {
        let (output, starts) = mpsc::unbounded_channel();
        (Arc::new(Self(output)), starts)
    }
}

impl Start {
    pub(crate) fn cancelled(&self) -> bool {
        self.resolve.is_closed()
    }

    pub(crate) async fn wait_cancelled(&mut self) {
        bounded(self.resolve.closed()).await;
    }

    pub(crate) fn fail(self, error: AgentError) {
        assert!(self.resolve.send(Err(error)).is_ok());
    }

    pub(crate) fn connect(self) -> AgentPeer {
        let (output, events) = mpsc::unbounded_channel();
        let (observations, calls) = mpsc::unbounded_channel();
        let deferred = Arc::new(AtomicBool::new(false));
        let final_events = Arc::new(Mutex::new(Vec::new()));
        let held_input = Arc::new(Mutex::new(None));
        let interrupt = Arc::new(Mutex::new(InterruptReceipt::default()));
        let unconsumed_on_close = Arc::new(Mutex::new(Vec::new()));
        let session = Session {
            output: Mutex::new(events),
            calls: observations,
            deferred: deferred.clone(),
            final_events: final_events.clone(),
            held_input: held_input.clone(),
            interrupt: interrupt.clone(),
            unconsumed_on_close: unconsumed_on_close.clone(),
        };
        assert!(self.resolve.send(Ok(session)).is_ok());
        AgentPeer {
            output,
            calls,
            deferred,
            final_events,
            held_input,
            interrupt,
            unconsumed_on_close,
        }
    }
}

impl AgentPeer {
    pub(crate) fn event(&self, event: AgentEvent) {
        assert!(self.output.send(event).is_ok());
    }

    pub(crate) async fn call(&mut self) -> Call {
        bounded(self.next_call()).await.expect("driver still alive")
    }

    pub(crate) async fn next_call(&mut self) -> Option<Call> {
        self.calls.recv().await
    }

    pub(crate) fn defer(&self, value: bool) {
        self.deferred.store(value, Ordering::Release);
    }

    pub(crate) async fn note_on_close(&self, id: NoticeId) {
        self.events_on_close([AgentEvent::InputConsumed {
            command_id: None,
            notices: vec![id],
        }])
        .await;
    }

    pub(crate) async fn events_on_close(&self, events: impl IntoIterator<Item = AgentEvent>) {
        self.final_events.lock().await.extend(events);
    }

    pub(crate) async fn hold_input(&self) -> oneshot::Sender<Result<InputDisposition, AgentError>> {
        let (send, receive) = oneshot::channel();
        assert!(self.held_input.lock().await.replace(receive).is_none());
        send
    }

    pub(crate) async fn report_queued_on_interrupt(&self, ids: Vec<MessageId>) {
        self.interrupt.lock().await.0 = ids;
    }

    pub(crate) async fn restore_on_interrupt(&self, ids: Vec<CommandId>) {
        self.interrupt.lock().await.1 = ids;
    }

    pub(crate) async fn restore_on_close(&self, ids: Vec<CommandId>) {
        *self.unconsumed_on_close.lock().await = ids;
    }
}

#[async_trait]
impl AgentDriver for ScriptedDriver {
    fn offers(&self) -> Vec<AgentOffer> {
        FakeDriver.offers()
    }

    async fn start(&self, request: AgentStart) -> Result<Box<dyn AgentSession>, AgentError> {
        let (resolve, response) = oneshot::channel();
        self.0
            .send(Start { request, resolve })
            .or(Err(AgentError::Failed))?;
        Ok(Box::new(response.await.or(Err(AgentError::Failed))??))
    }
}

#[async_trait]
impl AgentSession for Session {
    async fn input(
        &self,
        _: &CommandId,
        input: &AgentInput,
    ) -> Result<InputDisposition, AgentError> {
        let held = self.held_input.lock().await.take();
        let disposition = if self.deferred.load(Ordering::Acquire) {
            InputDisposition::Deferred
        } else {
            InputDisposition::Accepted
        };
        self.calls
            .send(Call::Input(input.clone(), disposition))
            .or(Err(AgentError::Failed))?;
        if let Some(held) = held {
            return held.await.or(Err(AgentError::Failed))?;
        }
        Ok(disposition)
    }

    async fn interrupt(&self) -> Result<InterruptReceipt, AgentError> {
        let receipt = std::mem::take(&mut *self.interrupt.lock().await);
        self.calls
            .send(Call::Interrupt)
            .or(Err(AgentError::Failed))?;
        Ok(receipt)
    }

    async fn settings(&self, choice: &AgentChoice) -> Result<(), AgentError> {
        self.calls
            .send(Call::Settings(choice.clone()))
            .or(Err(AgentError::Failed))
    }

    async fn next(&self) -> Result<Option<AgentEvent>, AgentError> {
        Ok(self.output.lock().await.recv().await)
    }

    async fn close(&self) -> AgentClose {
        let _ = self.calls.send(Call::Close);
        let mut output = self.output.lock().await;
        let mut events = Vec::new();
        while let Ok(event) = output.try_recv() {
            events.push(event);
        }
        events.append(&mut *self.final_events.lock().await);
        AgentClose {
            events,
            unconsumed: std::mem::take(&mut *self.unconsumed_on_close.lock().await),
        }
    }
}
