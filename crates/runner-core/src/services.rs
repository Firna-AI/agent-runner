//! Clock, connection, and optional service interfaces for embedders.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use runner_protocol::extensions::{ExtensionCommand, ExtensionEvent, ExtensionName};
use runner_protocol::files::reports::{
    ChangesReport, FilesUnavailable, RefreshReport, TurnChangedFile,
};
use runner_protocol::handshake::KnownCapability;
use runner_protocol::ids::RootId;
use runner_protocol::optional_reports::{ListeningPort, Skill};
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::stats::{CpuStats, DiskStats, MemoryStats, StatsSource, StatsUpdated};
use runner_protocol::turn_events::TurnContext;
use runner_protocol::turns::AgentChoice;
use runner_protocol::wire::{Count, Timestamp};
use runner_transport::Transport;

use crate::agent::AgentDriver;
use crate::error::{Error, ServiceError};
use crate::fake::FakeDriver;
use crate::file_service::{FileOperations, NoFileOperations, ReportKind, TreeCapture};
use crate::filter::OutputFilter;
use crate::settings::RootSettings;
use crate::update::{CheckOutcome, UpdateError, Updater};

/// Time used for event timestamps, reconnect delays, and shutdown.
#[cfg_attr(test, unimock::unimock(api = ClockMock))]
#[async_trait]
pub trait Clock: Send + Sync {
    /// Read Unix milliseconds suitable for a wire timestamp.
    fn now(&self) -> Result<Timestamp, Error>;
    /// Wait for a delay. Cancellation ends the wait.
    async fn sleep(&self, duration: Duration);
}

/// The system wall clock and Tokio timer.
pub struct SystemClock;

#[async_trait]
impl Clock for SystemClock {
    fn now(&self) -> Result<Timestamp, Error> {
        let elapsed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .or(Err(Error::Clock))?;
        let millis = i64::try_from(elapsed.as_millis()).or(Err(Error::Clock))?;
        Timestamp::from_millis(millis).or(Err(Error::Clock))
    }

    async fn sleep(&self, duration: Duration) {
        tokio::time::sleep(duration).await;
    }
}

/// Opens a new outbound transport on each reconnect.
#[async_trait]
pub trait Connector: Send + Sync {
    /// Dial the configured endpoint or obtain the next host connection.
    async fn connect(&self) -> Result<Connected, Error>;
}

/// A transport, its filter credential, and the host's EOF policy.
pub struct Connected {
    /// The framed connection to the backend.
    pub transport: Box<dyn Transport>,
    /// The bearer used by this connection. Local transports pass `None`.
    pub bearer: Option<SensitiveString>,
    /// Shut down after EOF and require a host restart after stream rotation.
    pub shutdown_on_eof: bool,
}

/// A request to capture complete reports for a welcome or a refresh.
pub struct ReportRequest<'a> {
    /// Configured roots, in request order.
    pub roots: &'a [RootSettings],
    /// Which reports to capture.
    pub kind: ReportKind<'a>,
    /// Capabilities the backend accepted for the connection.
    pub capabilities: &'a [KnownCapability],
}

/// Captured report data. The runner owns delivery metadata and part assembly.
pub enum FileReport {
    /// The complete selected tree of one root.
    Tree {
        /// The captured root.
        root_id: RootId,
        /// The tree and the inputs to its file and diff views.
        capture: TreeCapture,
    },
    /// The complete selected changes of one root.
    Changes {
        /// The captured root.
        root_id: RootId,
        /// Files and totals from the scan.
        report: ChangesReport,
    },
    /// A root whose last scan failed.
    Unavailable(FilesUnavailable),
    /// A full report of the listening ports.
    Ports(Vec<ListeningPort>),
    /// A full report of the visible skills.
    Skills {
        /// Skills available to Claude.
        claude: Vec<Skill>,
        /// Skills available to Codex.
        codex: Vec<Skill>,
    },
}

/// File inspection and optional report capture used by the runner.
#[async_trait]
pub trait FileReporter: Send + Sync {
    /// Access file commands and background updates implemented by this service.
    fn operations(&self) -> &dyn FileOperations {
        &NoFileOperations
    }

    /// List the optional reports the service can produce.
    fn capabilities(&self) -> Vec<KnownCapability> {
        Vec::new()
    }
    /// Capture complete reports in delivery order, with changes before the tree of a root.
    async fn report(&self, request: ReportRequest<'_>) -> Result<Vec<FileReport>, ServiceError>;
    /// Record the file baseline of a new turn when the source supports it.
    async fn checkpoint(
        &self,
        _roots: &[RootSettings],
        _turn: &TurnContext,
    ) -> Result<Option<Box<dyn FileCheckpoint>>, ServiceError> {
        Ok(None)
    }
}

/// A file baseline owned by one turn.
#[async_trait]
pub trait FileCheckpoint: Send + Sync {
    /// Read the files changed since this baseline after the agent closes.
    async fn changes(self: Box<Self>) -> Result<TurnFiles, ServiceError>;
}

/// Files changed by a turn, before the runner applies wire budgets.
pub struct TurnFiles {
    /// Files selected for the terminal event.
    pub files: Vec<TurnChangedFile>,
    /// Count of changed paths omitted from the list.
    pub omitted_file_count: Count,
}

/// Read a sample of CPU, memory, and disk usage.
#[async_trait]
pub trait StatsReader: Send + Sync {
    /// Sample stats for the configured roots at the supplied timestamp.
    async fn read(
        &self,
        roots: &[RootSettings],
        at: Timestamp,
    ) -> Result<StatsUpdated, ServiceError>;
}

/// Turn information that a negotiated extension can use at agent start.
pub struct ExtensionStart {
    /// The turn being started.
    pub turn: TurnContext,
    /// The selected agent and model settings.
    pub choice: AgentChoice,
}

/// An adopter's negotiated report, command, and agent-start handlers.
#[async_trait]
pub trait Reporter: Send + Sync {
    /// The extension name to offer in hello.
    fn name(&self) -> ExtensionName;
    /// Give an initial report after a welcome that activates this extension.
    async fn report(&self) -> Result<Vec<ExtensionEvent>, ServiceError> {
        Ok(Vec::new())
    }
    /// Process one command in wire order.
    async fn command(&self, command: ExtensionCommand)
    -> Result<Vec<ExtensionEvent>, ServiceError>;
    /// Run the hook before starting a process for a negotiated turn.
    async fn agent_start(
        &self,
        _start: &ExtensionStart,
    ) -> Result<Vec<ExtensionEvent>, ServiceError> {
        Ok(Vec::new())
    }
}

/// Dependencies supplied by an embedding program.
pub struct Services {
    /// The driver for agent turns.
    pub driver: Arc<dyn AgentDriver>,
    /// The GitHub credential gateway used by the private runner server.
    pub git_credentials: Option<Arc<dyn crate::git_credentials::Gateway>>,
    /// The gateway service that revokes turn tokens when their turns end.
    pub turn_revoker: Option<Arc<dyn crate::revocation::Revoker>>,
    /// File and optional report implementation.
    pub files: Arc<dyn FileReporter>,
    /// Resource sample implementation.
    pub stats: Arc<dyn StatsReader>,
    /// Update implementation.
    pub updater: Arc<dyn Updater>,
    /// Adopter extensions to negotiate on each connection.
    pub extensions: Vec<Arc<dyn Reporter>>,
    /// Clock for timestamps and timeouts.
    pub clock: Arc<dyn Clock>,
    /// In-memory filter shared with any host that receives a secret value.
    pub filter: Arc<OutputFilter>,
}

impl Default for Services {
    fn default() -> Self {
        Self {
            driver: Arc::new(FakeDriver),
            git_credentials: None,
            turn_revoker: None,
            files: Arc::new(UnavailableReports),
            stats: Arc::new(UnavailableReports),
            updater: Arc::new(UnavailableReports),
            extensions: Vec::new(),
            clock: Arc::new(SystemClock),
            filter: Arc::new(OutputFilter::default()),
        }
    }
}

struct UnavailableReports;

#[async_trait]
impl FileReporter for UnavailableReports {
    async fn report(&self, request: ReportRequest<'_>) -> Result<Vec<FileReport>, ServiceError> {
        let root_id = match request.kind.target() {
            Some(RefreshReport::Tree { root_id } | RefreshReport::Changes { root_id }) => {
                Some(root_id)
            }
            Some(RefreshReport::Ports | RefreshReport::Skills) => return Ok(Vec::new()),
            None => None,
        };
        Ok(request
            .roots
            .iter()
            .filter(|root| root_id.is_none_or(|id| id == &root.id))
            .map(|root| {
                FileReport::Unavailable(FilesUnavailable {
                    root_id: root.id.clone(),
                })
            })
            .collect())
    }
}

#[async_trait]
impl StatsReader for UnavailableReports {
    async fn read(
        &self,
        roots: &[RootSettings],
        at: Timestamp,
    ) -> Result<StatsUpdated, ServiceError> {
        Ok(StatsUpdated {
            sampled_at: at,
            source: StatsSource::Host,
            cpu: CpuStats {
                used_cores: None,
                limit_cores: None,
            },
            memory: MemoryStats {
                used_bytes: None,
                limit_bytes: None,
            },
            disks: roots
                .iter()
                .map(|root| DiskStats {
                    root_id: root.id.clone(),
                    total_bytes: None,
                    available_bytes: None,
                })
                .collect(),
        })
    }
}

#[async_trait]
impl Updater for UnavailableReports {
    fn available(&self) -> bool {
        false
    }

    async fn check(&self) -> Result<CheckOutcome, UpdateError> {
        Ok(CheckOutcome::Complete)
    }
}
