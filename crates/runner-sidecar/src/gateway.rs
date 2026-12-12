//! Compose the credential gateway for a sidecar process or an embedding server.

use std::collections::BTreeMap;
use std::future::{Future, IntoFuture};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use axum::Router;
use ed25519_dalek::VerifyingKey;
use runner_protocol::sensitive::SensitiveString;
use tokio::net::TcpListener;

use crate::clock::{Clock, WallClock};
use crate::destination::{AddressRule, SystemLookup};
use crate::error::{Error, LoginUnavailable};
use crate::hooks::RequestHooks;
use crate::http::GatewayClient;
use crate::jobs::Jobs;
use crate::logins::LoginStore;
use crate::oauth::OAuth;
use crate::oauth::provider::HttpRefresh;
use crate::revocation::{DenyList, RevocationStore};
use crate::server::State;
use crate::settings;
use crate::token::Keyring;
use crate::usage::UsageSink;

/// Settings supplied by an embedding server.
pub struct GatewaySettings {
    /// Verification keys indexed by the token's key ID.
    pub keys: BTreeMap<String, VerifyingKey>,
    /// The store that owns the login records and OAuth rotations.
    pub logins: Arc<dyn LoginStore>,
    /// The store that decides whether a verified turn can start a request.
    pub revocations: Arc<dyn RevocationStore>,
    /// The optional destination for usage from successful model answers.
    pub usage: Option<Arc<dyn UsageSink>>,
    /// The optional calls of the backend at the start and the end of each
    /// model and Git request.
    pub hooks: Option<Arc<dyn RequestHooks>>,
    /// Lets the gateway connect to loopback addresses, such as `127.0.0.1`
    /// and `::1`, of model upstreams and token endpoints, for development and
    /// tests. Set `false` in production. The gateway never connects to a
    /// private, link-local, shared, unique-local, unspecified, or multicast
    /// address.
    pub allow_loopback_upstreams: bool,
}

/// The model and Git credential gateway.
pub struct Gateway {
    listen: Option<SocketAddr>,
    state: Arc<State>,
}

impl Gateway {
    /// Build a gateway using stores supplied by the embedding server.
    /// The gateway does not connect to a model upstream or a token endpoint
    /// at a loopback, private, link-local, shared, unique-local, unspecified,
    /// or multicast address, also in the IPv4-mapped IPv6 form.
    /// [`GatewaySettings::allow_loopback_upstreams`] also permits loopback
    /// addresses.
    pub fn new(settings: GatewaySettings) -> Result<Self, Error> {
        Self::build(
            None,
            Keyring::new(settings.keys)?,
            settings.logins,
            settings.revocations,
            settings.usage,
            settings.hooks,
            AddressRule::Public {
                loopback: settings.allow_loopback_upstreams,
            },
        )
    }

    /// Load the sidecar's private TOML settings and file stores.
    /// The gateway connects to each address of the upstreams that the
    /// settings name.
    pub async fn load(path: &Path) -> Result<Self, Error> {
        Self::load_file_stores(path, None, None).await
    }

    /// Load the sidecar's private TOML settings and file stores with a usage sink for tests.
    #[cfg(feature = "test-support")]
    pub async fn load_with_usage(path: &Path, usage: Arc<dyn UsageSink>) -> Result<Self, Error> {
        Self::load_file_stores(path, Some(usage), None).await
    }

    /// Load the sidecar's private TOML settings and file stores with request
    /// hooks and an optional usage sink, for tests.
    #[cfg(feature = "test-support")]
    pub async fn load_with_hooks(
        path: &Path,
        usage: Option<Arc<dyn UsageSink>>,
        hooks: Arc<dyn RequestHooks>,
    ) -> Result<Self, Error> {
        Self::load_file_stores(path, usage, Some(hooks)).await
    }

    async fn load_file_stores(
        path: &Path,
        usage: Option<Arc<dyn UsageSink>>,
        hooks: Option<Arc<dyn RequestHooks>>,
    ) -> Result<Self, Error> {
        let (listen, keys, logins, revocations) = settings::load(path).await?;
        let revocations = DenyList::open(
            revocations.path,
            WallClock.now().ok_or(Error::Revocations)?,
            revocations.retention,
        )
        .await?;
        Self::build(
            Some(listen),
            keys,
            Arc::new(logins),
            Arc::new(revocations),
            usage,
            hooks,
            AddressRule::Any,
        )
    }

    fn build(
        listen: Option<SocketAddr>,
        keys: Keyring,
        logins: Arc<dyn LoginStore>,
        revocations: Arc<dyn RevocationStore>,
        usage: Option<Arc<dyn UsageSink>>,
        hooks: Option<Arc<dyn RequestHooks>>,
        rule: AddressRule,
    ) -> Result<Self, Error> {
        let client = Arc::new(GatewayClient::new(rule, Arc::new(SystemLookup))?);
        let clock: Arc<dyn Clock> = Arc::new(WallClock);
        let refresher = Arc::new(HttpRefresh(client.clone(), clock.clone()));
        let jobs = Jobs::default();
        let state = Arc::new(State {
            keys,
            http: client,
            oauth: Arc::new(OAuth::new(clock, refresher, logins, jobs.clone())),
            revocations,
            usage,
            hooks,
            jobs,
        });
        Ok(Self { listen, state })
    }

    /// The address named in the TOML settings, if the gateway was loaded from TOML.
    pub fn listen(&self) -> Option<SocketAddr> {
        self.listen
    }

    /// The gateway routes, with on-demand login refresh.
    pub fn router(&self) -> Router {
        self.state.clone().router()
    }

    /// The current access token of the GitHub login `id`, for a GitHub
    /// request of the embedding server outside a turn.
    /// When that token is expired or expiring, the gateway first refreshes the
    /// login and saves it in the login store, through the rotation of the Git
    /// credential route, with the same wait limit for the rotation right.
    /// It fails with `LoginUnavailable` when the login is unknown, or when the
    /// gateway cannot read, refresh, or save it.
    /// Finish each call before you call `finish`.
    pub async fn github_token(&self, id: &str) -> Result<SensitiveString, LoginUnavailable> {
        let login = self.state.oauth.github(id).await?;
        Ok(login.tokens.access_token)
    }

    /// Renew idle logins until the caller drops the returned future.
    pub async fn renew_logins(&self) {
        self.state.oauth.renew().await;
    }

    /// Stop reading abandoned model answers and drain rotations, revocations,
    /// usage reports, login refusal reports, and request hook calls.
    /// Call this after stopping the server and renewal loop.
    /// Pending rotation saves make a final attempt before the gateway finishes.
    pub async fn finish(&self) {
        self.state.jobs.finish().await;
    }

    /// Serve requests, renew idle logins, and drain gateway jobs on shutdown.
    pub async fn serve(
        self,
        listener: TcpListener,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> Result<(), Error> {
        let server = axum::serve(listener, self.router()).with_graceful_shutdown(shutdown);
        let result = tokio::select! {
            result = server.into_future() => result.or(Err(Error::Listener)),
            () = self.renew_logins() => Err(Error::Listener),
        };
        self.finish().await;
        result
    }
}
