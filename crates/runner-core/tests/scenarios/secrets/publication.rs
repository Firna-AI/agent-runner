//! Expiry and Stop while a tool event waits for durable publication.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Duration;

use runner_core::protocol::commands::BuiltinCommand;
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::ids::CommandId;
use runner_core::protocol::secrets::SecretDeny;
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
    disk: Arc<dyn Disk>,
    configure: impl FnOnce(&mut Services),
) -> (Host, Receiver, AgentPeer, Mcp, TurnCommand) {
    let (driver, mut starts) = ScriptedDriver::new();
    let host = Host::configure_services(
        disk,
        Services {
            driver,
            ..Services::default()
        },
        |_, services| configure(services),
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
    let (host, mut backend, mut agent, mut mcp, command) = start(disk.clone(), |_| {}).await;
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
    let (host, mut backend, _agent, mut mcp, _) = start(disk.clone(), |_| {}).await;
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
    let (host, mut backend, _agent, mut mcp, _) = start(disk.clone(), |services| {
        services.clock = Arc::new(ObservedClock(time.clone(), services.clock.clone()));
    })
    .await;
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

#[tokio::test]
async fn an_on_time_approval_answer_wins_when_its_deadline_is_also_ready() {
    let clock = Arc::new(DeadlineClock {
        now: AtomicI64::new(123),
        expire_after_read: AtomicI64::new(0),
        elapsed: Notify::new(),
    });
    let (host, mut backend, _agent, mut mcp, _) =
        start(Arc::new(MemoryDisk::default()), |services| {
            services.clock = clock.clone();
        })
        .await;
    request_approval(&mut mcp, 2).await;
    let BuiltinEvent::SecretRequest(request) = event(&mut backend).await else {
        panic!("expected a published approval request");
    };
    clock
        .expire_after_read
        .store(request.expires_at.as_millis(), Ordering::Relaxed);
    send(
        &backend,
        BuiltinCommand::SecretDeny(SecretDeny {
            command_id: CommandId::new("deny-at-deadline").unwrap(),
            request_id: request.request_id,
            message: Some("Denied before expiry".into()),
        }),
    )
    .await;
    assert_eq!(
        mcp.secret_reply(2).await,
        json!({"status":"denied", "message":"Denied before expiry"})
    );
    assert_eq!(clock.now().unwrap(), request.expires_at);
    mcp.close().await;
    host.shutdown().await;
}

struct DeadlineClock {
    now: AtomicI64,
    expire_after_read: AtomicI64,
    elapsed: Notify,
}

#[async_trait]
impl Clock for DeadlineClock {
    fn now(&self) -> Result<Timestamp, Error> {
        let now = self.now.load(Ordering::Relaxed);
        let expires = self.expire_after_read.swap(0, Ordering::Relaxed);
        if expires != 0 {
            // The registry uses the instant of receipt. The timer becomes ready
            // in the same poll that queues the validated answer.
            self.now.store(expires, Ordering::Relaxed);
            self.elapsed.notify_one();
        }
        Ok(Timestamp::from_millis(now)?)
    }

    async fn sleep(&self, duration: Duration) {
        if duration == Duration::from_secs(90) {
            self.elapsed.notified().await;
        } else {
            std::future::pending().await
        }
    }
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
