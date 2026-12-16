//! Build each connection's hello with data shared across the runner process.

use runner_protocol::extensions::ExtensionName;
use runner_protocol::handshake::{
    AgentOffer, Capability, Hello, KnownCapability, PROTOCOL_VERSION, Release,
};
use runner_protocol::ids::{ProcessStartId, RootId, RunnerId, StreamId};
use runner_protocol::wire::{Count, True};
use uuid::Uuid;

use crate::error::Error;

use super::Shared;

/// Hello fields fixed at runtime startup.
#[derive(Clone)]
pub(crate) struct HelloStartup {
    runner_id: RunnerId,
    process_start_id: ProcessStartId,
    release: Release,
    roots: Vec<RootId>,
    capabilities: Vec<Capability>,
    extensions: Vec<ExtensionName>,
}

impl HelloStartup {
    /// Collect the runner's stable identity and capabilities.
    pub(super) fn new(shared: &Shared, mut release: Release) -> Result<Self, Error> {
        release.features.sort();
        release.features.dedup();
        let settings = &shared.settings;
        let mut capabilities = Vec::new();
        for capability in shared.services.files.capabilities() {
            let enabled = match capability {
                KnownCapability::Ports => cfg!(target_os = "linux") && settings.ports.enabled,
                KnownCapability::Skills => settings.skills.enabled,
                KnownCapability::ContextFolder => settings.files.context_folder,
                KnownCapability::Attachments => {
                    settings.files.context_folder || settings.files.attachments_dir.is_some()
                }
                KnownCapability::Update | KnownCapability::MachineLogin => false,
            };
            if enabled && !capabilities.contains(&Capability::Known(capability)) {
                capabilities.push(Capability::Known(capability));
            }
        }
        if shared.update.enabled {
            capabilities.push(Capability::Known(KnownCapability::Update));
        }
        if settings.agents.machine_login {
            capabilities.push(Capability::Known(KnownCapability::MachineLogin));
        }
        Ok(Self {
            runner_id: settings.runner.id.clone(),
            process_start_id: ProcessStartId::new(Uuid::new_v4().to_string())?,
            release,
            roots: settings.roots.iter().map(|root| root.id.clone()).collect(),
            capabilities,
            extensions: shared
                .services
                .extensions
                .iter()
                .map(|extension| extension.name())
                .collect(),
        })
    }

    /// Supply the stream, current agent offers, and budgets for this connection.
    pub(crate) fn connection_hello(
        &self,
        stream_id: StreamId,
        agents: Vec<AgentOffer>,
        command_budget: Count,
        notice_budget: Count,
    ) -> Hello {
        Hello {
            protocol_version: PROTOCOL_VERSION,
            runner_id: self.runner_id.clone(),
            stream_id,
            process_start_id: self.process_start_id.clone(),
            release: self.release.clone(),
            agents,
            roots: self.roots.clone(),
            capabilities: self.capabilities.clone(),
            extensions: self.extensions.clone(),
            command_budget: Some(command_budget),
            notice_budget: Some(notice_budget),
            stop_cancel: Some(True::default()),
        }
    }
}
