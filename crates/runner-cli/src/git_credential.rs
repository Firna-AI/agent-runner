//! Compose the Git helper with the private runner socket and sidecar.

use std::io::{stdin, stdout};

use runner_core::git_credentials::socket;
use runner_core::protocol::sensitive::SensitiveString;
use runner_sidecar::git::{self, IoError};

pub(crate) struct Gateway(pub(crate) runner_sidecar::git::client::Client);

#[runner_core::async_trait]
impl runner_core::git_credentials::Gateway for Gateway {
    async fn request(
        &self,
        endpoint: &str,
        turn_token: &SensitiveString,
    ) -> Option<SensitiveString> {
        self.0.request(endpoint, turn_token).await.ok().flatten()
    }
}

struct Socket;

#[runner_core::async_trait]
impl git::Runner for Socket {
    async fn token(&self) -> Option<SensitiveString> {
        socket::request_from_environment().await
    }
}

pub(crate) async fn run(operation: &str) -> Result<(), IoError> {
    git::execute(operation, stdin().lock(), stdout().lock(), &Socket).await
}
