//! Credential sidecar and model gateway.

mod account;
mod clock;
mod endpoint;
pub mod error;
pub mod git;
mod headers;
mod http;
mod logins;
mod oauth;
mod proxy;
mod redaction;
mod refusal;
pub mod revocation;
mod route;
mod server;
mod settings;
mod storage;
pub mod token;
mod upload;

use std::future::Future;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use axum::Router;
use tokio::net::TcpListener;

use crate::clock::{Clock, WallClock};
use crate::error::Error;
use crate::oauth::OAuth;
use crate::oauth::provider::HttpRefresh;
use crate::revocation::DenyList;
use crate::server::State;

/// A gateway with the sidecar's private configuration and login store.
pub struct Gateway {
    listen: SocketAddr,
    state: Arc<State>,
}

impl Gateway {
    /// Load the sidecar settings and logins.
    pub async fn load(path: &Path) -> Result<Self, Error> {
        let (listen, keys, logins, revocation_settings) = settings::load(path).await?;
        let client = http::client()?;
        let clock: Arc<dyn Clock> = Arc::new(WallClock);
        let refresher = Arc::new(HttpRefresh(client.clone(), clock.clone()));
        let revocations = DenyList::open(
            revocation_settings.path,
            clock.now().ok_or(Error::Revocations)?,
            revocation_settings.retention,
        )
        .await?;
        let state = Arc::new(State {
            keys,
            logins,
            http: Arc::new(client),
            oauth: Arc::new(OAuth::new(clock, refresher)),
            revocations,
        });
        Ok(Self { listen, state })
    }

    /// The listener address named in the settings.
    pub fn listen(&self) -> SocketAddr {
        self.listen
    }

    /// The gateway routes, with on-demand login refresh.
    pub fn router(&self) -> Router {
        self.state.clone().router()
    }

    /// Serve requests and renew idle logins until shutdown.
    pub async fn serve(
        self,
        listener: TcpListener,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> Result<(), Error> {
        let renew = tokio::spawn(self.state.clone().renew());
        let result = axum::serve(listener, self.router())
            .with_graceful_shutdown(shutdown)
            .await;
        renew.abort();
        let _ = renew.await;
        self.state.oauth.finish().await;
        result.or(Err(Error::Listener))
    }
}
