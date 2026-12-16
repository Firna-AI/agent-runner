//! Admit machine turns and refresh the driver's login status on request.

use std::sync::Arc;

use runner_protocol::machine_login::{LoginCheck, LoginCheckReply};
use runner_protocol::replies::Reply;
use runner_protocol::turns::Agent;

use crate::error::{AgentError, Error};
use crate::link::{CommandPermit, Negotiated};

use super::Shared;
use super::engine::Engine;
use super::update_jobs::ServiceJobs;

impl Shared {
    /// Check the driver's current offer before reserving a machine turn.
    pub(super) fn admit_machine_login(&self, agent: Agent) -> Result<(), AgentError> {
        if agent != Agent::Claude {
            return Err(AgentError::Unavailable);
        }
        let login = self
            .services
            .driver
            .offers()
            .into_iter()
            .find(|offer| offer.agent == agent)
            .and_then(|offer| offer.machine_login)
            .ok_or(AgentError::Unavailable)?;
        if !login.logged_in {
            return Err(AgentError::NoLogin);
        }
        Ok(())
    }
}

impl Engine {
    /// Refresh the login and send a reply on the connection that requested it.
    pub(super) async fn login_check(
        &mut self,
        request: LoginCheck,
        negotiated: Arc<Negotiated>,
        jobs: &ServiceJobs,
        permit: CommandPermit,
    ) -> Result<(), Error> {
        let driver = self.shared.services.driver.clone();
        let id = request.command_id.clone();
        self.connection_reply(&id, negotiated, jobs, permit, async move {
            let machine_login = driver.check_machine_login(request.agent).await;
            Ok(Reply::LoginCheck(LoginCheckReply {
                command_id: request.command_id,
                machine_login,
            }))
        })
        .await
    }
}
