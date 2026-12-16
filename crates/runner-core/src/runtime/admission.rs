//! Check identities and credentials before reserving a turn.

use runner_protocol::credentials::{TurnCredential, parse_gateway_url};
use runner_protocol::handshake::AgentOffer;
use runner_protocol::ids::{CommandId, MessageId};
use runner_protocol::turn_events::TurnContext;
use runner_protocol::turns::Agent;

use crate::error::{AgentError, Error};

use super::Shared;
use super::end::Failure;
use super::revocation::{Bearer, bearer};

impl Shared {
    pub(super) async fn admit_turn(
        &self,
        turn: &TurnContext,
        command: &CommandId,
        message: &MessageId,
        agent: Agent,
        credential: &TurnCredential,
        offers: &[AgentOffer],
    ) -> Result<bool, Error> {
        let bearer = bearer(credential);
        if !self
            .screen_turn(turn, Some(command), Some(message), bearer)
            .await?
        {
            return Ok(false);
        }
        let (failure, revoke) = match credential {
            TurnCredential::Gateway(gateway) => {
                let valid_gateway = self.valid_gateway(&gateway.gateway_url);
                let failure = if !valid_gateway
                    || gateway
                        .git_credential_url
                        .as_deref()
                        .is_some_and(|url| parse_gateway_url(url).is_none())
                {
                    Failure::InvalidCommand
                } else if !offers.iter().any(|offer| {
                    offer.agent == agent && offer.login_kinds.contains(&gateway.login_kind)
                }) {
                    Failure::Agent(AgentError::Unavailable)
                } else {
                    return Ok(true);
                };
                (failure, bearer.filter(|_| valid_gateway))
            }
            TurnCredential::Machine => match self.admit_machine_login(agent, offers) {
                Ok(()) => return Ok(true),
                Err(error) => (Failure::Agent(error), None),
            },
        };
        self.reject(turn.clone(), Some(message.clone()), failure, revoke)
            .await?;
        Ok(false)
    }

    fn valid_gateway(&self, gateway: &str) -> bool {
        parse_gateway_url(gateway).is_some()
            && self
                .services
                .turn_revoker
                .as_ref()
                .is_none_or(|revoker| revoker.revocation_url(gateway).is_ok())
    }

    pub(super) async fn screen_turn(
        &self,
        turn: &TurnContext,
        command: Option<&CommandId>,
        message: Option<&MessageId>,
        credential: Option<Bearer<'_>>,
    ) -> Result<bool, Error> {
        match self.check_turn(turn) {
            Ok(()) => {}
            Err(Error::Identity) => {
                self.invalid(None).await?;
                return Ok(false);
            }
            Err(error) => return Err(error),
        }
        if self.read_only(&turn.thread_id).await? {
            self.read_only_warning(command.cloned()).await?;
            return Ok(false);
        }
        if let Some(message) = message {
            match self.services.filter.identity(message.as_str()) {
                Ok(()) => return self.check_end_identity(turn).await,
                Err(Error::Identity) => {}
                Err(error) => return Err(error),
            }
        }
        let credential = credential.filter(|(gateway, _)| self.valid_gateway(gateway));
        self.reject(turn.clone(), None, Failure::InvalidCommand, credential)
            .await?;
        Ok(false)
    }
}
