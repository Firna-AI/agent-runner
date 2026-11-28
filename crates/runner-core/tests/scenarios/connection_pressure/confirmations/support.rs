//! Transport and journal probes for event confirmation scenarios.

use std::sync::Arc;

use runner_core::protocol::codec::{self, Message};
use runner_core::protocol::envelope::Confirm;
use runner_core::protocol::ids::StreamId;
use runner_core::protocol::wire::Count;
use runner_core::transport::error::Error as TransportError;
use runner_core::transport::{Frame, Transport};
use runner_core::{Disk, DiskError, MemoryDisk, async_trait};
use tokio::sync::{Mutex, Semaphore, mpsc, watch};

use crate::support::{Host, bounded, welcome};

struct TestTransport {
    incoming: Mutex<mpsc::UnboundedReceiver<Frame>>,
    outgoing: mpsc::UnboundedSender<Message>,
    received: Arc<Semaphore>,
    blocked: Option<Arc<PausedSend>>,
}

pub(super) struct PausedSend {
    pub(super) started: Semaphore,
    pub(super) release: Semaphore,
}

impl PausedSend {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            started: Semaphore::new(0),
            release: Semaphore::new(0),
        })
    }
}

#[async_trait]
impl Transport for TestTransport {
    async fn send(&self, message: &Message) -> Result<(), TransportError> {
        if let Some(blocked) = &self.blocked
            && matches!(message, Message::Event(_))
        {
            blocked.started.add_permits(1);
            blocked.release.acquire().await.unwrap().forget();
        }
        self.outgoing
            .send(message.clone())
            .or(Err(TransportError::WriteUnusable))
    }

    async fn receive(&self) -> Result<Option<Frame>, TransportError> {
        let frame = self.incoming.lock().await.recv().await;
        if frame.is_some() {
            self.received.add_permits(1);
        }
        Ok(frame)
    }
}

pub(super) struct Peer {
    pub(super) send: mpsc::UnboundedSender<Frame>,
    pub(super) receive: mpsc::UnboundedReceiver<Message>,
    pub(super) received: Arc<Semaphore>,
}

impl Peer {
    pub(super) fn attach(
        host: &Host,
        blocked: Option<Arc<PausedSend>>,
        shutdown_on_eof: bool,
    ) -> Self {
        let (send, incoming) = mpsc::unbounded_channel();
        let (outgoing, receive) = mpsc::unbounded_channel();
        let received = Arc::new(Semaphore::new(0));
        host.attach(
            Box::new(TestTransport {
                incoming: Mutex::new(incoming),
                outgoing,
                received: received.clone(),
                blocked,
            }),
            shutdown_on_eof,
        );
        Self {
            send,
            receive,
            received,
        }
    }

    pub(super) async fn handshake(&mut self) -> StreamId {
        let Some(Message::Hello(hello)) = bounded(self.receive.recv()).await else {
            panic!("expected hello");
        };
        self.send(welcome(&hello, 0));
        hello.stream_id
    }

    pub(super) fn confirm(&self, stream_id: &StreamId, number: u64) {
        self.send(confirm(stream_id, number));
    }

    pub(super) async fn read_through(&mut self, count: u32) -> bool {
        bounded(async {
            tokio::select! {
                result = self.received.acquire_many(count) => {
                    result.unwrap().forget();
                    true
                }
                _ = self.receive.recv() => false,
            }
        })
        .await
    }

    pub(super) fn send(&self, message: Message) {
        self.send
            .send(Frame::new(codec::encode(&message).unwrap()).unwrap())
            .unwrap();
    }
}

pub(super) fn confirm(stream_id: &StreamId, number: u64) -> Message {
    Message::Confirm(Confirm {
        stream_id: stream_id.clone(),
        through_event_number: Count::new(number).unwrap(),
    })
}

#[derive(Debug, Default, Clone, Copy)]
pub(super) struct SavedPosition {
    pub(super) last_event: u64,
    pub(super) confirmed: u64,
}

pub(super) struct ObservedDisk {
    disk: MemoryDisk,
    saved: watch::Sender<SavedPosition>,
}

pub(super) fn watched_disk() -> (Arc<ObservedDisk>, watch::Receiver<SavedPosition>) {
    let (saved, observer) = watch::channel(SavedPosition::default());
    (
        Arc::new(ObservedDisk {
            disk: MemoryDisk::default(),
            saved,
        }),
        observer,
    )
}

#[async_trait]
impl Disk for ObservedDisk {
    async fn load(&self) -> Result<Option<Vec<u8>>, DiskError> {
        self.disk.load().await
    }

    async fn save(&self, bytes: Vec<u8>) -> Result<(), DiskError> {
        let state: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        self.disk.save(bytes).await?;
        self.saved.send_replace(SavedPosition {
            last_event: state["lastEvent"].as_u64().unwrap(),
            confirmed: state["confirmed"].as_u64().unwrap(),
        });
        Ok(())
    }
}
