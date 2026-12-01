//! Run the file service through a connection with controlled watch notifications.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use runner_core::file_service::{CapturedDiff, FileOperations, FileUpdate, FileUpdates};
use runner_core::protocol::codec::Message;
use runner_core::protocol::commands::{BuiltinCommand, Command};
use runner_core::protocol::events::{BuiltinEvent, Event};
use runner_core::protocol::files::reads::{FileDiff, FileError};
use runner_core::protocol::handshake::{Capability, KnownCapability, Release, Welcome};
use runner_core::protocol::ids::RootId;
use runner_core::protocol::wire::Count;
use runner_core::transport::{Transport, stdio};
use runner_core::{
    Connected, Connector, Error, FileReport, FileReporter, MemoryDisk, OutputFilter, ReportRequest,
    RootSettings, Runner, Runtime, ServiceError, Services, Settings, async_trait,
};
use runner_files::Files;
use tokio::io::{duplex, split};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;

const IO_LIMIT: Duration = Duration::from_secs(5);

pub struct Session {
    peer: Box<dyn Transport>,
    updates: mpsc::UnboundedSender<FileUpdate>,
    task: JoinHandle<Result<(), Error>>,
}

impl Session {
    pub async fn start(
        mut settings: Settings,
        filter: OutputFilter,
        accepted: &[KnownCapability],
    ) -> Self {
        settings.stats.interval_seconds = 0;
        let (updates, source) = mpsc::unbounded_channel();
        let services = Services {
            files: Arc::new(WatchedFiles {
                files: Files::new(&settings),
                updates: Mutex::new(Some(source)),
            }),
            filter: Arc::new(filter),
            ..Services::default()
        };
        let (runner, backend) = duplex(65_536);
        let (read, write) = split(runner);
        let connector = Arc::new(Pipe(Mutex::new(Some(stdio::attach(read, write)))));
        let (read, write) = split(backend);
        let session = Self {
            peer: stdio::attach(read, write),
            updates,
            task: tokio::spawn(
                Box::new(
                    Runtime::new(
                        settings,
                        Release {
                            version: "0.1.0".into(),
                            target: "test-target".into(),
                            features: Vec::new(),
                        },
                        Arc::new(MemoryDisk::default()),
                        connector,
                        services,
                    )
                    .unwrap(),
                )
                .run(Box::pin(std::future::pending())),
            ),
        };
        let Message::Hello(hello) = session.receive().await else {
            panic!("expected a hello");
        };
        session
            .send(Message::Welcome(Welcome {
                protocol_version: hello.protocol_version,
                accepted_protocol_versions: vec![hello.protocol_version],
                stream_id: hello.stream_id,
                confirmed_through: Count::ZERO,
                capabilities: accepted.iter().copied().map(Capability::Known).collect(),
                extensions: Vec::new(),
                tools: Vec::new(),
                command_budget: None,
                notice_budget: None,
                stop_cancel: None,
            }))
            .await;
        session
    }

    pub async fn ready(&self) -> Vec<BuiltinEvent> {
        let mut reports = Vec::new();
        loop {
            let event = self.event().await;
            if matches!(event, BuiltinEvent::RunnerReady) {
                return reports;
            }
            reports.push(event);
        }
    }

    pub fn notify(&self, root_id: RootId, paths: &[&str]) {
        self.updates
            .send(FileUpdate::Root {
                root_id,
                paths: Some(paths.iter().map(|path| (*path).to_owned()).collect()),
            })
            .unwrap_or_else(|_| panic!("expected a live file update source"));
    }

    pub async fn command(&self, command: BuiltinCommand) {
        self.send(Message::Command(Command::Builtin(command))).await;
    }

    pub async fn event(&self) -> BuiltinEvent {
        let Message::Event(envelope) = self.receive().await else {
            panic!("expected a numbered event");
        };
        let Event::Builtin(event) = envelope.event else {
            panic!("expected a builtin event");
        };
        event
    }

    pub async fn receive(&self) -> Message {
        timeout(IO_LIMIT, self.peer.receive())
            .await
            .expect("runner response timed out")
            .unwrap()
            .expect("runner disconnected")
            .decode()
            .unwrap()
    }

    async fn send(&self, message: Message) {
        timeout(IO_LIMIT, self.peer.send(&message))
            .await
            .expect("runner write timed out")
            .unwrap();
    }

    pub async fn close(self) {
        let Self { peer, task, .. } = self;
        drop(peer);
        timeout(IO_LIMIT, task).await.unwrap().unwrap().unwrap();
    }
}

struct Pipe(Mutex<Option<Box<dyn Transport>>>);

#[async_trait]
impl Connector for Pipe {
    async fn connect(&self) -> Result<Connected, Error> {
        let transport = self
            .0
            .lock()
            .or(Err(Error::Task))?
            .take()
            .ok_or(Error::Disconnected)?;
        Ok(Connected {
            transport,
            bearer: None,
            shutdown_on_eof: true,
        })
    }
}

struct WatchedFiles {
    files: Files,
    updates: Mutex<Option<mpsc::UnboundedReceiver<FileUpdate>>>,
}

#[async_trait]
impl FileReporter for WatchedFiles {
    fn capabilities(&self) -> Vec<KnownCapability> {
        self.files.capabilities()
    }

    fn operations(&self) -> &dyn FileOperations {
        self
    }

    async fn report(&self, request: ReportRequest<'_>) -> Result<Vec<FileReport>, ServiceError> {
        self.files.report(request).await
    }
}

#[async_trait]
impl FileOperations for WatchedFiles {
    async fn diff(
        &self,
        root: &RootSettings,
        request: &FileDiff,
    ) -> Result<CapturedDiff, FileError> {
        self.files.diff(root, request).await
    }

    fn updates(&self) -> Option<Box<dyn FileUpdates>> {
        let source = self.updates.lock().ok()?.take()?;
        Some(Box::new(Updates(source)))
    }
}

struct Updates(mpsc::UnboundedReceiver<FileUpdate>);

#[async_trait]
impl FileUpdates for Updates {
    async fn next(&mut self) -> Option<FileUpdate> {
        self.0.recv().await
    }
}
