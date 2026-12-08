//! Loopback servers and private files for gateway tests.

pub mod hooks;
pub mod stores;
pub mod usage;

use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use axum::Router;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ed25519_dalek::{Signer as _, SigningKey};
use runner_sidecar::Gateway;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

pub const FUTURE: i64 = 4_102_444_800_000;
pub const CLAUDE_KEY: &str = "test-anthropic-key";
pub const OPENAI_KEY: &str = "test-openai-key";

pub struct Server {
    addr: SocketAddr,
    shutdown: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
}

impl Server {
    pub async fn start(app: Router) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (shutdown, signal) = oneshot::channel();
        #[expect(
            clippy::disallowed_methods,
            reason = "the loopback test server runs outside any gateway tracker"
        )]
        let task = tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = signal.await;
                })
                .await
                .unwrap();
        });
        Self {
            addr,
            shutdown: Some(shutdown),
            task,
        }
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn localhost_url(&self) -> String {
        format!("http://localhost:{}", self.addr.port())
    }

    pub async fn stop(mut self) {
        self.shutdown.take().unwrap().send(()).unwrap();
        (&mut self.task).await.unwrap();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub async fn gateway(dir: &TempDir, settings: &str) -> Server {
    Server::start(load_gateway(dir, settings).await.router()).await
}

pub async fn load_gateway(dir: &TempDir, settings: &str) -> Gateway {
    Gateway::load(&gateway_settings(dir, settings))
        .await
        .unwrap()
}

pub fn gateway_settings(dir: &TempDir, settings: &str) -> PathBuf {
    let path = dir.path().join("sidecar.toml");
    let public_key = URL_SAFE_NO_PAD.encode(signing_key().verifying_key().as_bytes());
    private_file(
        &path,
        format!("listen = '127.0.0.1:0'\n{settings}\n[ keys ]\nfixture = '{public_key}'\n"),
    );
    path
}

pub fn api_key_logins(upstream: &str) -> String {
    format!(
        "
[[logins]]
id = 'claude-key'
agent = 'claude'
kind = 'api-key'
api_key = '{CLAUDE_KEY}'
upstream = '{upstream}/anthropic'

[[logins]]
id = 'codex-key'
agent = 'codex'
kind = 'api-key'
api_key = '{OPENAI_KEY}'
upstream = '{upstream}/v1'
"
    )
}

pub fn private_file(path: &Path, bytes: impl AsRef<[u8]>) {
    std::fs::write(path, bytes).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

pub fn token(prefix: &str, agent: &str, login: &str, github: Option<&str>) -> String {
    signed(prefix, agent, login, "fixture", FUTURE, github)
}

pub fn signed(
    prefix: &str,
    agent: &str,
    login: &str,
    kid: &str,
    exp: i64,
    github: Option<&str>,
) -> String {
    let mut claims = serde_json::json!({
        "kid": kid, "agent": agent, "loginId": login, "turnId": "turn-1", "exp": exp
    });
    if let Some(github) = github {
        claims["githubLoginId"] = serde_json::json!(github);
    }
    let encoded = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap());
    let input = format!("{prefix}tt1.{encoded}");
    let signature = signing_key().sign(input.as_bytes());
    format!("{input}.{}", URL_SAFE_NO_PAD.encode(signature.to_bytes()))
}

fn signing_key() -> SigningKey {
    SigningKey::from_bytes(&[42; 32])
}

pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}
