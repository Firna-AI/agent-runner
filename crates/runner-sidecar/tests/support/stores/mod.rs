//! In-memory stores and typed fixtures for embedded gateway tests.

mod gate;
mod logins;
mod records;
mod revocations;

use std::collections::BTreeMap;
use std::sync::Arc;

use reqwest::Url;
use runner_protocol::credentials::LoginKind;
use runner_protocol::ids::TurnId;
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turns::Agent;
use runner_protocol::wire::Timestamp;
use runner_sidecar::hooks::RequestHooks;
use runner_sidecar::logins::{GitHubLogin, ModelCredential, ModelLogin, Tokens};
use runner_sidecar::revocation::RevocationStore;
use runner_sidecar::token::{Claims, sign};
use runner_sidecar::usage::UsageSink;
use runner_sidecar::{Gateway, GatewaySettings};

use super::{FUTURE, OPENAI_KEY, Server, signing_key};

pub use self::logins::MemoryLogins;
pub use self::revocations::MemoryRevocations;

pub const LOGIN: &str = "fixture-login";
pub const FIXED_TOKEN: &str = "fixture-subscription-token";
const KID: &str = "fixture";

pub fn embedded(logins: Arc<MemoryLogins>, revocations: Arc<dyn RevocationStore>) -> Gateway {
    embedded_with(logins, revocations, None, None)
}

/// Build an embedded gateway with an optional usage sink and optional
/// request hooks. It may connect to the loopback upstreams of the tests.
pub fn embedded_with(
    logins: Arc<MemoryLogins>,
    revocations: Arc<dyn RevocationStore>,
    usage: Option<Arc<dyn UsageSink>>,
    hooks: Option<Arc<dyn RequestHooks>>,
) -> Gateway {
    build_embedded(logins, revocations, usage, hooks, true)
}

/// Build an embedded gateway that refuses loopback upstreams, as in
/// production.
pub fn embedded_without_loopback(logins: Arc<MemoryLogins>) -> Gateway {
    let revocations = Arc::new(MemoryRevocations::default());
    build_embedded(logins, revocations, None, None, false)
}

fn build_embedded(
    logins: Arc<MemoryLogins>,
    revocations: Arc<dyn RevocationStore>,
    usage: Option<Arc<dyn UsageSink>>,
    hooks: Option<Arc<dyn RequestHooks>>,
    allow_loopback_upstreams: bool,
) -> Gateway {
    Gateway::new(GatewaySettings {
        keys: BTreeMap::from([(KID.to_owned(), signing_key().verifying_key())]),
        logins,
        revocations,
        usage,
        hooks,
        allow_loopback_upstreams,
    })
    .unwrap()
}

pub fn api_login(upstream: &Server) -> ModelLogin {
    ModelLogin {
        agent: Agent::Codex,
        upstream: Some(Url::parse(&upstream.url()).unwrap()),
        credential: ModelCredential::ApiKey(SensitiveString::new(OPENAI_KEY)),
    }
}

pub fn fixed_login(upstream: &Server) -> ModelLogin {
    ModelLogin {
        agent: Agent::Claude,
        upstream: Some(Url::parse(&upstream.url()).unwrap()),
        credential: ModelCredential::FixedToken(SensitiveString::new(FIXED_TOKEN)),
    }
}

pub fn oauth_login(upstream: &Server, expires_at: i64) -> ModelLogin {
    let base = Url::parse(&upstream.url()).unwrap();
    ModelLogin {
        agent: Agent::Claude,
        upstream: Some(base.clone()),
        credential: ModelCredential::OAuth {
            tokens: Tokens {
                access_token: SensitiveString::new("old-access"),
                refresh_token: SensitiveString::new("old-refresh"),
                expires_at: Timestamp::from_millis(expires_at).unwrap(),
            },
            account_id: None,
            refresh_url: Some(base.join("refresh").unwrap()),
            client_id: Some("test-client".to_owned()),
        },
    }
}

pub fn turn(agent: Agent, kind: LoginKind, turn: &str) -> SensitiveString {
    sign(
        &Claims {
            kid: KID.to_owned(),
            agent,
            login_id: LOGIN.to_owned(),
            turn_id: TurnId::new(turn).unwrap(),
            exp: Timestamp::from_millis(FUTURE).unwrap(),
            github_login_id: None,
        },
        kind,
        &signing_key(),
    )
    .unwrap()
}

pub fn codex_request(
    client: &reqwest::Client,
    sidecar: &Server,
    turn: &SensitiveString,
) -> reqwest::RequestBuilder {
    client
        .post(format!("{}/v1/model/codex/responses", sidecar.url()))
        .bearer_auth(turn.expose())
        .body("{}")
}

pub fn github_login(upstream: &Server) -> GitHubLogin {
    GitHubLogin {
        tokens: Tokens {
            access_token: SensitiveString::new("old-git-access"),
            refresh_token: SensitiveString::new("old-git-refresh"),
            expires_at: Timestamp::from_millis(0).unwrap(),
        },
        client_id: "test-app".to_owned(),
        client_secret: SensitiveString::new("test-app-secret"),
        refresh_url: Some(Url::parse(&format!("{}/git-refresh", upstream.url())).unwrap()),
    }
}
