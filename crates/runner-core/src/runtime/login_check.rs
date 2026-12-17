//! Admit machine turns and refresh the driver's login status on request.

use std::sync::Arc;

use runner_protocol::handshake::AgentOffer;
use runner_protocol::machine_login::{LoginCheck, LoginCheckReply};
use runner_protocol::replies::Reply;
use runner_protocol::turns::Agent;

use crate::error::{AgentError, Error};
use crate::link::{CommandPermit, Negotiated};

use super::Shared;
use super::driver::supports_machine_login;
use super::engine::Engine;
use super::update_jobs::ServiceJobs;

impl Shared {
    /// Check the connection's machine offer and the driver's current login status.
    pub(super) fn admit_machine_login(
        &self,
        agent: Agent,
        offers: &[AgentOffer],
    ) -> Result<(), AgentError> {
        if !supports_machine_login(agent)
            || !offers
                .iter()
                .any(|offer| offer.agent == agent && offer.machine_login.is_some())
        {
            return Err(AgentError::Unavailable);
        }
        let logged_in = self
            .services
            .driver
            .offers()
            .into_iter()
            .find(|offer| offer.agent == agent)
            .and_then(|offer| offer.machine_login)
            .is_some_and(|login| login.logged_in);
        if !logged_in {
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
