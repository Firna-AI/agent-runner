//! A driver whose start, input, exit, and events are controlled by a test.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use runner_core::protocol::handshake::AgentOffer;
use runner_core::protocol::ids::{MessageId, NoticeId};
use runner_core::protocol::turns::AgentChoice;
use runner_core::{
    AgentDriver, AgentError, AgentEvent, AgentInput, AgentSession, AgentStart, FakeDriver,
    InputDisposition, async_trait,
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
    final_notes: Arc<Mutex<Vec<NoticeId>>>,
    queued_on_interrupt: Arc<Mutex<Vec<MessageId>>>,
}

struct Session {
    output: Mutex<mpsc::UnboundedReceiver<AgentEvent>>,
    calls: mpsc::UnboundedSender<Call>,
    deferred: Arc<AtomicBool>,
    final_notes: Arc<Mutex<Vec<NoticeId>>>,
    queued_on_interrupt: Arc<Mutex<Vec<MessageId>>>,
}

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
        let final_notes = Arc::new(Mutex::new(Vec::new()));
        let queued_on_interrupt = Arc::new(Mutex::new(Vec::new()));
        let session = Session {
            output: Mutex::new(events),
            calls: observations,
            deferred: deferred.clone(),
            final_notes: final_notes.clone(),
            queued_on_interrupt: queued_on_interrupt.clone(),
        };
        assert!(self.resolve.send(Ok(session)).is_ok());
        AgentPeer {
            output,
            calls,
            deferred,
            final_notes,
            queued_on_interrupt,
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
        self.final_notes.lock().await.push(id);
    }

    pub(crate) async fn report_queued_on_interrupt(&self, ids: Vec<MessageId>) {
        *self.queued_on_interrupt.lock().await = ids;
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
    async fn input(&self, input: &AgentInput) -> Result<InputDisposition, AgentError> {
        let disposition = if self.deferred.load(Ordering::Acquire) {
            InputDisposition::Deferred
        } else {
            InputDisposition::Accepted
        };
        self.calls
            .send(Call::Input(input.clone(), disposition))
            .or(Err(AgentError::Failed))?;
        Ok(disposition)
    }

    async fn interrupt(&self) -> Result<Vec<MessageId>, AgentError> {
        let queued = std::mem::take(&mut *self.queued_on_interrupt.lock().await);
        self.calls
            .send(Call::Interrupt)
            .or(Err(AgentError::Failed))?;
        Ok(queued)
    }

    async fn settings(&self, choice: &AgentChoice) -> Result<(), AgentError> {
        self.calls
            .send(Call::Settings(choice.clone()))
            .or(Err(AgentError::Failed))
    }

    async fn next(&self) -> Result<Option<AgentEvent>, AgentError> {
        Ok(self.output.lock().await.recv().await)
    }

    async fn close(&self) -> Vec<NoticeId> {
        let _ = self.calls.send(Call::Close);
        let mut output = self.output.lock().await;
        let mut notes = std::mem::take(&mut *self.final_notes.lock().await);
        while let Ok(event) = output.try_recv() {
            if let AgentEvent::NoticesRead(ids) = event {
                notes.extend(ids);
            }
        }
        notes
    }
}
