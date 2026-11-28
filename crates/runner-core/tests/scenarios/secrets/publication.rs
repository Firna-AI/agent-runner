//! Expiry and Stop while a tool event waits for durable publication.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::turn_events::TurnEndState;
use runner_core::protocol::turns::TurnCommand;
use runner_core::protocol::wire::Timestamp;
use runner_core::{Clock, Disk, DiskError, Error, MemoryDisk, Services, async_trait};
use runner_receiver::{MemoryStore, Receiver};
use serde_json::json;
use tokio::sync::Notify;

use crate::support::{
    AgentPeer, Call, Host, ScriptedDriver, bounded, control, event, ready, send, stats, turn,
};

use super::client::Mcp;
use super::relay::Offer;

const TOOL_CALL: &[u8] = br#""type":"tool.call""#;
const SECRET_REQUEST: &[u8] = br#""type":"secret.request""#;

struct HeldSave {
    disk: MemoryDisk,
    event: &'static [u8],
    held: AtomicBool,
    entered: Notify,
    release: Notify,
}

impl HeldSave {
    fn new(event: &'static [u8]) -> Self {
        Self {
            disk: MemoryDisk::default(),
            event,
            held: AtomicBool::new(false),
            entered: Notify::new(),
            release: Notify::new(),
        }
    }
}

#[async_trait]
impl Disk for HeldSave {
    async fn load(&self) -> Result<Option<Vec<u8>>, DiskError> {
        self.disk.load().await
    }

    async fn save(&self, bytes: Vec<u8>) -> Result<(), DiskError> {
        if bytes
            .windows(self.event.len())
            .any(|part| part == self.event)
            && !self.held.swap(true, Ordering::AcqRel)
        {
            self.entered.notify_one();
            self.release.notified().await;
        }
        self.disk.save(bytes).await
    }
}

#[derive(Default)]
struct TimeRead {
    armed: AtomicBool,
    read: Notify,
}

struct ObservedClock(Arc<TimeRead>, Arc<dyn Clock>);

#[async_trait]
impl Clock for ObservedClock {
    fn now(&self) -> Result<Timestamp, Error> {
        let now = self.1.now();
        if self.0.armed.swap(false, Ordering::AcqRel) {
            self.0.read.notify_one();
        }
        now
    }

    async fn sleep(&self, duration: Duration) {
        self.1.sleep(duration).await;
    }
}

async fn start(
    disk: Arc<HeldSave>,
    time: Arc<TimeRead>,
) -> (Host, Receiver, AgentPeer, Mcp, TurnCommand) {
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::configure_services(
        disk,
        Services {
            driver,
            ..Services::default()
        },
        |_, services| services.clock = Arc::new(ObservedClock(time, services.clock.clone())),
    );
    let mut backend = bounded(Receiver::accept(
        host.pipe(),
        None,
        Arc::new(MemoryStore::default()),
        &Offer("lookup"),
    ))
    .await
    .unwrap();
    ready(&mut backend).await;
    let command = turn("thread", "held-tool-save");
    send(&backend, BuiltinCommand::Turn(Box::new(command.clone()))).await;
    let start = bounded(starts.recv()).await.unwrap();
    let mut mcp = Mcp::start(&start.request.runner_mcp);
    let agent = start.connect();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::TurnStarted(_)
    ));
    mcp.initialize().await;
    (host, backend, agent, mcp, command)
}

#[tokio::test]
async fn stop_signals_the_agent_before_a_blocked_tool_save_can_finish() {
    let disk = Arc::new(HeldSave::new(TOOL_CALL));
    let (host, mut backend, mut agent, mut mcp, command) =
        start(disk.clone(), Arc::default()).await;
    mcp.call(2, "lookup", json!({})).await;
    bounded(disk.entered.notified()).await;
    send(&backend, BuiltinCommand::Stop(control("stop", &command))).await;
    let close = tokio::time::timeout(Duration::from_secs(2), agent.next_call()).await;
    assert!(
        matches!(close, Ok(Some(Call::Close))),
        "Stop left the agent running behind the tool save"
    );
    disk.release.notify_one();
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::ToolCall(call) if call.turn_id == command.turn_id)
    );
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::TurnCompleted(end)
        if end.turn.turn_id == command.turn_id && end.state == TurnEndState::Stopped)
    );
    assert_eq!(mcp.reply().await["result"]["isError"], true);
    mcp.close().await;
    host.shutdown().await;
}

#[tokio::test]
async fn approval_expires_while_its_own_save_is_blocked() {
    let disk = Arc::new(HeldSave::new(SECRET_REQUEST));
    let (host, mut backend, _agent, mut mcp, _) = start(disk.clone(), Arc::default()).await;
    request_approval(&mut mcp, 2).await;
    bounded(disk.entered.notified()).await;
    host.advance_clock_to(Timestamp::from_millis(90_123).unwrap());
    assert_approval_expired(&mut mcp, 2).await;
    disk.release.notify_one();
    assert!(
        matches!(event(&mut backend).await, BuiltinEvent::SecretRequest(request)
        if request.expires_at.as_millis() == 90_123)
    );
    mcp.close().await;
    host.shutdown().await;
}

#[tokio::test]
async fn approval_that_expires_before_its_save_is_skipped() {
    let time = Arc::new(TimeRead::default());
    let disk = Arc::new(HeldSave::new(TOOL_CALL));
    let (host, mut backend, _agent, mut mcp, _) = start(disk.clone(), time.clone()).await;
    mcp.call(2, "lookup", json!({})).await;
    bounded(disk.entered.notified()).await;
    time.armed.store(true, Ordering::Release);
    request_approval(&mut mcp, 3).await;
    bounded(time.read.notified()).await;
    host.advance_clock_to(Timestamp::from_millis(90_123).unwrap());
    assert_approval_expired(&mut mcp, 3).await;
    disk.release.notify_one();
    assert!(matches!(
        event(&mut backend).await,
        BuiltinEvent::ToolCall(_)
    ));
    send(&backend, stats("after-expiry")).await;
    let next = event(&mut backend).await;
    assert!(
        matches!(next, BuiltinEvent::StatsUpdated(_)),
        "unexpected event after expiry: {next:?}"
    );
    mcp.close().await;
    host.shutdown().await;
}

async fn request_approval(mcp: &mut Mcp, id: u64) {
    mcp.call(
        id,
        "run_with_secrets",
        json!({"secrets":["PREVIEW_TOKEN"], "command":"true"}),
    )
    .await;
}

async fn assert_approval_expired(mcp: &mut Mcp, id: u64) {
    let reply = tokio::time::timeout(Duration::from_secs(2), mcp.secret_reply(id)).await;
    assert!(
        matches!(reply, Ok(ref reply) if *reply == json!({"status":"expired"})),
        "approval stayed pending after its deadline: {reply:?}"
    );
}
