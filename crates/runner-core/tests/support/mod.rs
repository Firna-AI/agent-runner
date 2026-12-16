//! In-process pipe connections and a host for tagged runner scenarios.

mod clock;
mod driver;
mod raw;

use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use runner_core::protocol::commands::{BuiltinCommand, Command};
use runner_core::protocol::credentials::{GatewayCredential, LoginKind, TurnCredential};
use runner_core::protocol::events::BuiltinEvent;
use runner_core::protocol::handshake::{Hello, Release};
use runner_core::protocol::ids::{CommandId, MessageId, RootId, RunnerId, ThreadId, TurnId};
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::protocol::turns::{
    Agent, AgentChoice, Effort, TurnCommand, TurnControl, UserMessage,
};
use runner_core::protocol::wire::Timestamp;
use runner_core::transport::{Transport, stdio};
use runner_core::{
    Connected, Connector, Disk, Error, RootSettings, Runner, RunnerSettings, Runtime, Services,
    Settings, StatsSettings, async_trait,
};
use runner_receiver::{Acceptance, MemoryStore, Received, Receiver, StoredEvent, WelcomeOptions};
use tokio::io::{DuplexStream, WriteHalf, duplex, sink, split};
use tokio::sync::{Mutex, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use self::clock::TestClock;

pub(crate) use self::driver::{AgentPeer, Call, ScriptedDriver, Start};
pub(crate) use self::raw::{
    begin_stdio, begin_stdio_with, builtin, read, send_line, send_raw, send_wire, stats, welcome,
};

pub(crate) const TOKEN: &str = "test-turn-token-abcdef0123456789";

struct Pipes(Mutex<mpsc::UnboundedReceiver<Result<Connected, Error>>>);

#[async_trait]
impl Connector for Pipes {
    async fn connect(&self) -> Result<Connected, Error> {
        self.0
            .lock()
            .await
            .recv()
            .await
            .ok_or(Error::Disconnected)?
    }
}

pub(crate) struct Policy;

#[async_trait]
impl Acceptance for Policy {
    async fn accept(&self, hello: &Hello, _: Option<&SensitiveString>) -> Option<WelcomeOptions> {
        Some(WelcomeOptions {
            capabilities: hello.capabilities.clone(),
            extensions: hello.extensions.clone(),
            tools: Vec::new(),
        })
    }
}

pub(crate) struct Host {
    pipes: mpsc::UnboundedSender<Result<Connected, Error>>,
    clock: Arc<TestClock>,
    shutdown: oneshot::Sender<()>,
    task: JoinHandle<Result<(), Error>>,
}

impl Host {
    pub(crate) fn spawn(disk: Arc<dyn Disk>, services: Services) -> Self {
        Self::configured(disk, services, |_| {})
    }

    pub(crate) fn configured(
        disk: Arc<dyn Disk>,
        services: Services,
        configure: impl FnOnce(&mut Settings),
    ) -> Self {
        Self::configure_services(disk, services, |settings, _| configure(settings))
    }

    pub(crate) fn configure_services(
        disk: Arc<dyn Disk>,
        mut services: Services,
        configure: impl FnOnce(&mut Settings, &mut Services),
    ) -> Self {
        let clock = Arc::new(TestClock::new());
        services.clock = clock.clone();
        let (pipes, input) = mpsc::unbounded_channel();
        let connector = Arc::new(Pipes(Mutex::new(input)));
        let mut settings = Settings {
            runner: RunnerSettings {
                id: RunnerId::new("runner").unwrap(),
                state_file: PathBuf::from("state.json"),
            },
            roots: vec![RootSettings {
                id: RootId::new("repo").unwrap(),
                path: PathBuf::from("/project"),
                base_branch: None,
            }],
            connection: Default::default(),
            agents: Default::default(),
            files: Default::default(),
            boat: Default::default(),
            stats: StatsSettings {
                interval_seconds: 0,
            },
            ports: Default::default(),
            skills: Default::default(),
            org_skills: Default::default(),
            update: Default::default(),
        };
        configure(&mut settings, &mut services);
        let release = Release {
            version: "0.1.0".to_owned(),
            target: "test-target".to_owned(),
            features: Vec::new(),
        };
        let runner: Box<dyn Runner> =
            Box::new(Runtime::new(settings, release, disk, connector, services).unwrap());
        let (shutdown, signal) = oneshot::channel();
        let task = tokio::spawn(runner.run(Box::pin(async {
            let _ = signal.await;
        })));
        Self {
            pipes,
            clock,
            shutdown,
            task,
        }
    }

    pub(crate) fn pipe(&self) -> Box<dyn Transport> {
        let (reader, writer) = self.open_pipe(false);
        stdio::attach(reader, writer)
    }

    pub(crate) fn stdio_pipe(&self) -> (Box<dyn Transport>, WriteHalf<DuplexStream>) {
        let (reader, writer) = self.open_pipe(true);
        (stdio::attach(reader, sink()), writer)
    }

    fn open_pipe(
        &self,
        shutdown_on_eof: bool,
    ) -> (tokio::io::ReadHalf<DuplexStream>, WriteHalf<DuplexStream>) {
        let (left, right) = duplex(65_536);
        let (reader, writer) = split(left);
        self.attach(stdio::attach(reader, writer), shutdown_on_eof);
        split(right)
    }

    pub(crate) fn attach(&self, transport: Box<dyn Transport>, shutdown_on_eof: bool) {
        assert!(
            self.pipes
                .send(Ok(Connected {
                    transport,
                    bearer: None,
                    shutdown_on_eof,
                }))
                .is_ok(),
            "runner is still connecting"
        );
    }

    pub(crate) fn fail_connection(&self, cause: Error) {
        assert!(self.pipes.send(Err(cause)).is_ok());
    }

    pub(crate) async fn backend(&self, store: Arc<MemoryStore>) -> Receiver {
        bounded(Receiver::accept(self.pipe(), None, store, &Policy))
            .await
            .unwrap()
    }

    pub(crate) fn allow_reconnect(&self) {
        self.clock.resume();
    }

    pub(crate) fn advance_clock_to(&self, time: Timestamp) {
        self.clock.advance_to(time);
    }

    pub(crate) async fn crash(self) {
        self.task.abort();
        assert!(bounded(self.task).await.unwrap_err().is_cancelled());
    }

    pub(crate) async fn shutdown(self) {
        self.shutdown.send(()).unwrap();
        bounded(self.task).await.unwrap().unwrap();
    }

    pub(crate) async fn wait(self) {
        self.result().await.unwrap();
    }

    pub(crate) async fn result(self) -> Result<(), Error> {
        bounded(self.task).await.unwrap()
    }
}

pub(crate) async fn bounded<T>(future: impl Future<Output = T>) -> T {
    timeout(Duration::from_secs(5), future)
        .await
        .expect("test I/O timed out")
}

pub(crate) async fn event(receiver: &mut Receiver) -> BuiltinEvent {
    let Some(Ok(Received::Event(delivery))) = bounded(receiver.next()).await else {
        panic!("expected an event notification");
    };
    let StoredEvent::Builtin(event) = delivery.event else {
        panic!("expected a builtin event");
    };
    event.event
}

pub(crate) async fn ready(receiver: &mut Receiver) {
    assert!(matches!(
        event(receiver).await,
        BuiltinEvent::FilesUnavailable(_) | BuiltinEvent::FileSnapshot(_)
    ));
    assert!(matches!(
        event(receiver).await,
        BuiltinEvent::StatsUpdated(_)
    ));
    assert!(matches!(event(receiver).await, BuiltinEvent::RunnerReady));
}

pub(crate) async fn send(receiver: &Receiver, command: BuiltinCommand) {
    bounded(receiver.commands().send(Command::Builtin(command)))
        .await
        .unwrap();
}

pub(crate) fn turn(thread: &str, turn: &str) -> TurnCommand {
    TurnCommand {
        command_id: CommandId::new(format!("start-{turn}")).unwrap(),
        thread_id: ThreadId::new(thread).unwrap(),
        turn_id: TurnId::new(turn).unwrap(),
        choice: choice(),
        message: UserMessage {
            id: MessageId::new(format!("message-{turn}")).unwrap(),
            text: "first input".to_owned(),
        },
        credential: TurnCredential::Gateway(GatewayCredential {
            gateway_url: "https://example.invalid".to_owned(),
            token: SensitiveString::new(TOKEN),
            login_kind: LoginKind::ApiKey,
            account: None,
            prompt_cache_ttl: None,
            git_credential_url: None,
        }),
        attachments: None,
        instructions: Some("Saved instructions".to_owned()),
        commit_author: None,
        mcp_servers: None,
        notices: None,
    }
}

pub(crate) fn gateway_mut(turn: &mut TurnCommand) -> &mut GatewayCredential {
    let TurnCredential::Gateway(gateway) = &mut turn.credential else {
        panic!("expected a gateway turn");
    };
    gateway
}

pub(crate) fn choice() -> AgentChoice {
    AgentChoice {
        agent: Agent::Codex,
        model: "model".to_owned(),
        effort: Effort::Low,
        fast: false,
    }
}

pub(crate) fn control(command_id: &str, command: &TurnCommand) -> TurnControl {
    TurnControl {
        command_id: CommandId::new(command_id).unwrap(),
        thread_id: command.thread_id.clone(),
        turn_id: command.turn_id.clone(),
    }
}
