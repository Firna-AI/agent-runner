//! Check confirmation admission and coalescing across an in-flight save.

mod stdio;
mod support;

use std::sync::Arc;

use runner_core::protocol::codec::Message;
use runner_core::{Disk, DiskError, Error, MemoryDisk, Services, async_trait};
use tokio::sync::{Semaphore, mpsc};

use crate::support::{Host, bounded, read};

use self::support::{PausedSend, Peer, watched_disk};

#[tokio::test]
async fn a_held_confirmation_retires_the_event_only_after_its_send_returns() {
    let (disk, mut saved) = watched_disk();
    let host = Host::spawn(disk, Services::default());
    let pause = PausedSend::new();
    let mut peer = Peer::attach(&host, Some(pause.clone()), true);
    let stream = peer.handshake().await;
    bounded(pause.started.acquire()).await.unwrap().forget();
    peer.confirm(&stream, 1);
    peer.confirm(&stream, 0);
    assert!(
        peer.read_through(3).await,
        "the peer stopped reading before the first send returned"
    );
    let position = *saved.borrow();
    assert!(position.last_event >= 1);
    assert_eq!(position.confirmed, 0);

    pause.release.add_permits(1);
    assert!(
        matches!(bounded(peer.receive.recv()).await, Some(Message::Event(event))
        if event.header.event_number.get() == 1)
    );
    let confirmed = bounded(saved.wait_for(|state| state.confirmed > 0))
        .await
        .unwrap()
        .confirmed;
    assert_eq!(confirmed, 1);
    pause.release.add_permits(3);
    host.shutdown().await;
}

#[tokio::test]
async fn a_confirmation_beyond_the_last_saved_event_closes_the_connection() {
    let (disk, saved) = watched_disk();
    let host = Host::spawn(disk, Services::default());
    let pause = PausedSend::new();
    let mut peer = Peer::attach(&host, Some(pause.clone()), true);
    let stream = peer.handshake().await;
    bounded(pause.started.acquire()).await.unwrap().forget();
    peer.confirm(&stream, 100);
    assert_eq!(bounded(peer.receive.recv()).await, None);
    let result = host.result().await;
    assert!(matches!(result, Err(Error::Confirm)), "{result:?}");
    assert_eq!(saved.borrow().confirmed, 0);
}

#[tokio::test]
async fn a_reconnect_holds_the_shared_cursor_until_it_resends_each_event() {
    let (disk, mut saved) = watched_disk();
    let host = Host::spawn(disk, Services::default());

    let mut old = Peer::attach(&host, None, false);
    let stream = old.handshake().await;
    let first = bounded(old.receive.recv()).await.unwrap();
    let second = bounded(old.receive.recv()).await.unwrap();
    assert!(matches!(&second, Message::Event(event) if event.header.event_number.get() == 2));
    drop(old.send);
    host.allow_reconnect();

    let pause = PausedSend::new();
    let mut reconnect = Peer::attach(&host, Some(pause.clone()), true);
    assert_eq!(reconnect.handshake().await, stream);
    reconnect.confirm(&stream, 2);
    reconnect.confirm(&stream, 1);
    assert!(
        reconnect.read_through(3).await,
        "the replacement rejected the cursor shared with the old connection"
    );
    assert_eq!(saved.borrow().confirmed, 0);
    pause.release.add_permits(1);
    assert_eq!(bounded(reconnect.receive.recv()).await, Some(first));
    assert_eq!(
        bounded(saved.wait_for(|state| state.confirmed != 0))
            .await
            .unwrap()
            .confirmed,
        1
    );
    pause.release.add_permits(1);
    assert_eq!(bounded(reconnect.receive.recv()).await, Some(second));
    assert_eq!(
        bounded(saved.wait_for(|state| state.confirmed >= 2))
            .await
            .unwrap()
            .confirmed,
        2
    );
    pause.release.add_permits(6);
    host.shutdown().await;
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
