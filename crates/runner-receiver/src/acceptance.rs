//! Backend policy for accepting a runner and negotiating its welcome.

use async_trait::async_trait;
use runner_protocol::backend_tools::BackendTool;
use runner_protocol::extensions::ExtensionName;
use runner_protocol::handshake::{Capability, Hello, KnownCapability, Welcome};
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::wire::Count;

/// Authorize a supported runner hello before opening its event stream.
#[async_trait]
pub trait Acceptance: Send + Sync {
    /// Decide on the runner identity, release, version, and optional WebSocket bearer.
    /// Return `None` to close the connection without a welcome.
    async fn accept(
        &self,
        hello: &Hello,
        bearer: Option<&SensitiveString>,
    ) -> Option<WelcomeOptions>;
}

/// Backend-selected options for an accepted runner.
#[derive(Default)]
pub struct WelcomeOptions {
    /// Capabilities to accept when the runner offered them.
    pub capabilities: Vec<Capability>,
    /// Extensions to activate when the runner offered them.
    pub extensions: Vec<ExtensionName>,
    /// Tools offered by the backend for this connection.
    pub tools: Vec<BackendTool>,
}

impl WelcomeOptions {
    pub(crate) fn welcome(mut self, hello: &Hello, confirmed_through: Count) -> Welcome {
        self.capabilities
            .push(Capability::Known(KnownCapability::StopCancel));
        Welcome {
            protocol_version: hello.protocol_version,
            accepted_protocol_versions: vec![hello.protocol_version],
            stream_id: hello.stream_id.clone(),
            confirmed_through,
            capabilities: intersect(self.capabilities, &hello.capabilities),
            extensions: intersect(self.extensions, &hello.extensions),
            tools: self.tools,
            command_budget: hello.command_budget,
            notice_budget: hello.notice_budget,
        }
    }
}

fn intersect<T: PartialEq>(requested: Vec<T>, offered: &[T]) -> Vec<T> {
    let mut accepted = Vec::new();
    for item in requested {
        if offered.contains(&item) && !accepted.contains(&item) {
            accepted.push(item);
        }
    }
    accepted
}
