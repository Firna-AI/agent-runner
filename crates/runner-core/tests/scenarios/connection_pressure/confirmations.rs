//! Check confirmation admission and coalescing across an in-flight save.

use std::future::pending;
use std::sync::Arc;

use runner_core::protocol::codec::{self, Message};
use runner_core::protocol::envelope::Confirm;
use runner_core::protocol::ids::StreamId;
use runner_core::protocol::wire::Count;
use runner_core::transport::error::Error as TransportError;
use runner_core::transport::{Frame, Transport};
use runner_core::{Disk, DiskError, Error, MemoryDisk, Services, async_trait};
use tokio::sync::{Mutex, Semaphore, mpsc};

use crate::support::{Host, bounded, read, welcome};

struct TestTransport {
    incoming: Mutex<mpsc::UnboundedReceiver<Frame>>,
    outgoing: mpsc::UnboundedSender<Message>,
    received: Arc<Semaphore>,
    blocked: Option<Arc<Semaphore>>,
}

#[async_trait]
impl Transport for TestTransport {
    async fn send(&self, message: &Message) -> Result<(), TransportError> {
        if let Some(blocked) = &self.blocked
            && matches!(message, Message::Event(_))
        {
            blocked.add_permits(1);
            return pending().await;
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

struct Peer {
    send: mpsc::UnboundedSender<Frame>,
    receive: mpsc::UnboundedReceiver<Message>,
    received: Arc<Semaphore>,
}

impl Peer {
    fn attach(host: &Host, blocked: Option<Arc<Semaphore>>, shutdown_on_eof: bool) -> Self {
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

    async fn handshake(&mut self) -> StreamId {
        let Some(Message::Hello(hello)) = bounded(self.receive.recv()).await else {
            panic!("expected hello");
        };
        self.send(welcome(&hello, 0));
        hello.stream_id
    }

    fn confirm(&self, stream_id: &StreamId, number: u64) {
        self.send(Message::Confirm(Confirm {
            stream_id: stream_id.clone(),
            through_event_number: Count::new(number).unwrap(),
        }));
    }

    fn send(&self, message: Message) {
        self.send
            .send(Frame::new(codec::encode(&message).unwrap()).unwrap())
            .unwrap();
    }
}

#[tokio::test]
async fn a_confirmation_cannot_acknowledge_a_saved_but_unsent_event() {
    let host = Host::spawn(Arc::new(MemoryDisk::default()), Services::default());
    let entered = Arc::new(Semaphore::new(0));
    let mut peer = Peer::attach(&host, Some(entered.clone()), true);
    let stream = peer.handshake().await;
    bounded(entered.acquire()).await.unwrap().forget();
    peer.confirm(&stream, 1);
    drop(peer.send);
    host.allow_reconnect();
    let result = host.result().await;
    assert!(matches!(result, Err(Error::Confirm)), "{result:?}");
}

struct ConfirmSaves {
    disk: MemoryDisk,
    saves: mpsc::UnboundedSender<u64>,
    release: Semaphore,
}

#[async_trait]
impl Disk for ConfirmSaves {
    async fn load(&self) -> Result<Option<Vec<u8>>, DiskError> {
        self.disk.load().await
    }

    async fn save(&self, bytes: Vec<u8>) -> Result<(), DiskError> {
        let state: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let cursor = state["confirmed"].as_u64().unwrap();
        if cursor > 0 {
            self.saves.send(cursor).unwrap();
        }
        if cursor == 1 {
            self.release.acquire().await.unwrap().forget();
        }
        self.disk.save(bytes).await
    }
}

#[tokio::test]
async fn newer_confirmations_coalesce_while_the_first_one_saves() {
    let (saves, mut writes) = mpsc::unbounded_channel();
    let disk = Arc::new(ConfirmSaves {
        disk: MemoryDisk::default(),
        saves,
        release: Semaphore::new(0),
    });
    let host = Host::spawn(disk.clone(), Services::default());
    let mut peer = Peer::attach(&host, None, true);
    let stream = peer.handshake().await;
    for number in 1..=3 {
        assert!(
            matches!(bounded(peer.receive.recv()).await, Some(Message::Event(event))
            if event.header.event_number.get() == number)
        );
    }
    peer.confirm(&stream, 1);
    assert_eq!(bounded(writes.recv()).await, Some(1));
    peer.confirm(&stream, 2);
    peer.confirm(&stream, 3);
    bounded(peer.received.acquire_many(4))
        .await
        .unwrap()
        .forget();
    disk.release.add_permits(1);
    assert_eq!(bounded(writes.recv()).await, Some(3));
    host.shutdown().await;
}

#[tokio::test]
async fn the_last_confirmation_is_saved_when_the_peer_immediately_disconnects() {
    let disk = Arc::new(MemoryDisk::default());
    let host = Host::spawn(disk.clone(), Services::default());
    let mut peer = Peer::attach(&host, None, false);
    let stream = peer.handshake().await;
    for _ in 0..3 {
        assert!(matches!(
            bounded(peer.receive.recv()).await,
            Some(Message::Event(_))
        ));
    }
    peer.confirm(&stream, 3);
    drop(peer.send);
    host.allow_reconnect();
    let next = host.pipe();
    assert!(matches!(read(&*next).await, Some(Message::Hello(_))));
    let state: serde_json::Value =
        serde_json::from_slice(&disk.load().await.unwrap().unwrap()).unwrap();
    assert_eq!(state["confirmed"], 3);
    host.shutdown().await;
}
