//! Apply the runtime's machine-login rules to the host's agent driver.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use runner_protocol::credentials::TurnCredential;
use runner_protocol::handshake::AgentOffer;
use runner_protocol::machine_login::MachineLogin;
use runner_protocol::turns::Agent;

use crate::agent::{AgentDriver, AgentSession, AgentStart};
use crate::error::AgentError;
use crate::services::Services;

/// Only Claude supports machine login.
pub(super) fn supports_machine_login(agent: Agent) -> bool {
    agent == Agent::Claude
}

/// Wrap the driver once for all uses in this runtime.
pub(super) fn with_machine_login(services: Services, enabled: bool) -> Services {
    Services {
        driver: Arc::new(MachineLoginDriver {
            driver: services.driver,
            enabled,
            warned: AtomicBool::new(false),
        }),
        ..services
    }
}

struct MachineLoginDriver {
    driver: Arc<dyn AgentDriver>,
    enabled: bool,
    warned: AtomicBool,
}

#[async_trait]
impl AgentDriver for MachineLoginDriver {
    fn offers(&self) -> Vec<AgentOffer> {
        let mut offers = self.driver.offers();
        let mut removed = false;
        for offer in &mut offers {
            if !self.enabled || !supports_machine_login(offer.agent) {
                removed |= offer.machine_login.take().is_some();
            }
        }
        if removed && !self.warned.swap(true, Ordering::Relaxed) {
            let reason = if self.enabled {
                "the agent does not support machine login"
            } else {
                "machine login is disabled"
            };
            tracing::warn!(
                "[runner-core/driver] ignored a driver machine login offer because {reason}"
            );
        }
        offers
    }

    async fn check_machine_login(&self, agent: Agent) -> Option<MachineLogin> {
        if self.enabled && supports_machine_login(agent) {
            self.driver.check_machine_login(agent).await
        } else {
            None
        }
    }

    async fn start(&self, request: AgentStart) -> Result<Box<dyn AgentSession>, AgentError> {
        if !self.enabled && matches!(request.credential, TurnCredential::Machine) {
            return Err(AgentError::Unavailable);
        }
        self.driver.start(request).await
    }
}
