//! Integration scenarios using a scratch installation and a local signed feed.

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::sync::Arc;

use base64::{Engine, engine::general_purpose::STANDARD};
use data_encoding::HEXLOWER;
use ring::digest::{SHA256, digest};
use ring::signature::{Ed25519KeyPair, KeyPair};
use runner_core::Updater;
use runner_core::protocol::handshake::{PROTOCOL_VERSION, Release};
use semver::Version;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use url::Url;

use crate::install::Install;
use crate::manifest::{Build, Key};
use crate::process::SystemProcess;
use crate::{ApplyStatus, CheckStatus, Error, ReleaseUpdater};

const ORIGINAL: &[u8] = b"previous runner executable";
const NEW: &[u8] = b"new runner executable";
const AGENT: &[u8] = b"unchanged agent part";
const ORIGIN_VERSION: &str = "1.0.0";
const NEW_VERSION: &str = "1.1.0";
const TARGET: &str = "test-target";
const FEATURES: &[&str] = &["boat", "org-skills"];

struct Fixture {
    _root: TempDir,
    key: Ed25519KeyPair,
    server: JoinHandle<()>,
    responses: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    requests: Arc<Mutex<Vec<String>>>,
    base_url: Url,
    updater: ReleaseUpdater,
}

impl Fixture {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let install = Install::new(root.path().to_path_buf()).unwrap();
        let current = install.release(&Version::parse(ORIGIN_VERSION).unwrap());
        fs::create_dir_all(&current).unwrap();
        fs::create_dir(install.staged_path()).unwrap();
        fs::write(current.join("agent-runner"), ORIGINAL).unwrap();
        fs::write(current.join("claude"), AGENT).unwrap();
        install
            .activate(&Version::parse(ORIGIN_VERSION).unwrap())
            .unwrap();
        let key = Ed25519KeyPair::from_seed_unchecked(&[3; 32]).unwrap();
        let responses = Arc::new(Mutex::new(HashMap::new()));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url =
            Url::parse(&format!("http://{}/feed/", listener.local_addr().unwrap())).unwrap();
        let server = tokio::spawn(serve_feed(listener, responses.clone(), requests.clone()));
        let updater = updater(install, &key, base_url.clone(), ORIGIN_VERSION);
        Self {
            _root: root,
            key,
            server,
            responses,
            requests,
            base_url,
            updater,
        }
    }

    fn restarted(&self) -> ReleaseUpdater {
        updater(
            self.updater.install.clone(),
            &self.key,
            self.base_url.clone(),
            NEW_VERSION,
        )
    }

    async fn serve_release(&self, payload: Value, binary: &[u8]) {
        let payload = serde_json::to_vec(&payload).unwrap();
        let mut feed = self.responses.lock().await;
        feed.insert(
            self.updater.manifest.as_ref().unwrap().path().to_owned(),
            serde_json::to_vec(&json!({
                "payload": STANDARD.encode(&payload),
                "signatures": [{"keyId": "builder", "signature": STANDARD.encode(self.key.sign(&payload).as_ref())}],
            })).unwrap(),
        );
        feed.insert(
            self.updater
                .manifest
                .as_ref()
                .unwrap()
                .join("agent-runner")
                .unwrap()
                .path()
                .to_owned(),
            binary.to_vec(),
        );
    }

    fn active_binary(&self) -> Vec<u8> {
        fs::read(self.updater.install.root.join("current/agent-runner")).unwrap()
    }

    fn staged_binary(&self) -> std::path::PathBuf {
        self.updater
            .install
            .staged_path()
            .join(NEW_VERSION)
            .join("agent-runner")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

fn updater(install: Install, key: &Ed25519KeyPair, base_url: Url, version: &str) -> ReleaseUpdater {
    let build = Build::new(
        Release {
            version: version.to_owned(),
            target: TARGET.to_owned(),
            features: FEATURES
                .iter()
                .rev()
                .map(|&feature| feature.to_owned())
                .collect(),
        },
        vec![Key {
            id: "builder".to_owned(),
            bytes: key.public_key().as_ref().try_into().unwrap(),
        }],
    )
    .unwrap();
    ReleaseUpdater {
        manifest: Some(build.manifest_url(base_url).unwrap()),
        install,
        build: Arc::new(build),
        checking: Mutex::new(()),
        loopback: true,
        process: Arc::new(SystemProcess("unused.toml".into())),
    }
}

fn release() -> Value {
    json!({
        "version": NEW_VERSION, "protocolVersion": 1, "target": TARGET, "features": FEATURES,
        "parts": [part("agent-runner", NEW), part("claude", AGENT)]
    })
}

fn part(name: &str, bytes: &[u8]) -> Value {
    json!({"name": name, "url": name, "sizeBytes": bytes.len(), "sha256": HEXLOWER.encode(digest(&SHA256, bytes).as_ref())})
}

async fn serve_feed(
    listener: TcpListener,
    responses: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    requests: Arc<Mutex<Vec<String>>>,
) {
    loop {
        let (stream, _) = listener.accept().await.unwrap();
        let responses = responses.clone();
        let requests = requests.clone();
        tokio::spawn(async move { serve_request(stream, responses, requests).await });
    }
}

async fn serve_request(
    stream: TcpStream,
    responses: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    requests: Arc<Mutex<Vec<String>>>,
) {
    let mut reader = BufReader::new(stream);
    let mut request = String::new();
    reader.read_line(&mut request).await.unwrap();
    let mut line = String::new();
    while reader.read_line(&mut line).await.unwrap() > 0 && line != "\r\n" {
        line.clear();
    }
    let path = request.split_whitespace().nth(1).unwrap();
    requests.lock().await.push(path.to_owned());
    let response = responses.lock().await.get(path).cloned();
    let (status, bytes) = response
        .as_deref()
        .map_or(("404 Not Found", &[][..]), |bytes| ("200 OK", bytes));
    let stream = reader.get_mut();
    stream
        .write_all(
            format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                bytes.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    stream.write_all(bytes).await.unwrap();
}

#[tokio::test]
async fn stages_only_changed_downloads_and_rolls_back_an_unconfirmed_release() {
    let fixture = Fixture::new().await;
    fixture.serve_release(release(), NEW).await;
    let updater = &fixture.updater;
    assert_eq!(updater.check_now().await, Ok(CheckStatus::AwaitingWelcome));
    updater.welcome(&[PROTOCOL_VERSION]).await.unwrap();
    assert_eq!(updater.check_now().await, Ok(CheckStatus::Staged));
    assert_eq!(fixture.active_binary(), ORIGINAL);
    assert_eq!(
        fixture.requests.lock().await.as_slice(),
        [
            "/feed/test-target/boat+org-skills/manifest.json",
            "/feed/test-target/boat+org-skills/manifest.json",
            "/feed/test-target/boat+org-skills/agent-runner"
        ],
    );
    assert_eq!(updater.apply().await, Ok(ApplyStatus::Activated));
    assert_eq!(fixture.active_binary(), NEW);
    assert_eq!(fixture.restarted().pending_confirmation().await, Ok(true));
    assert_eq!(updater.apply().await, Ok(ApplyStatus::RolledBack));
    assert_eq!(fixture.active_binary(), ORIGINAL);
    assert_eq!(updater.check_now().await, Err(Error::FailedRelease));
    assert_eq!(updater.apply().await, Ok(ApplyStatus::Unchanged));
}

#[tokio::test]
async fn revalidates_staging_and_keeps_the_release_that_receives_welcome() {
    let fixture = Fixture::new().await;
    fixture.serve_release(release(), NEW).await;
    let updater = &fixture.updater;
    updater.welcome(&[PROTOCOL_VERSION]).await.unwrap();
    assert_eq!(updater.check_now().await, Ok(CheckStatus::Staged));
    let staged = fixture.staged_binary();
    let replacement = fixture.updater.install.staged_path().join("elsewhere");
    fs::write(&replacement, NEW).unwrap();
    fs::remove_file(&staged).unwrap();
    symlink(&replacement, &staged).unwrap();
    assert_eq!(updater.apply().await, Err(Error::Part));
    assert_eq!(fixture.active_binary(), ORIGINAL);
    fs::remove_file(&staged).unwrap();
    fs::write(staged, vec![0; NEW.len()]).unwrap();
    assert_eq!(updater.apply().await, Err(Error::Part));
    assert_eq!(fixture.active_binary(), ORIGINAL);
    assert_eq!(updater.check_now().await, Ok(CheckStatus::Staged));
    assert_eq!(updater.apply().await, Ok(ApplyStatus::Activated));
    let restarted = fixture.restarted();
    assert_eq!(restarted.pending_confirmation().await, Ok(true));
    restarted.welcome(&[PROTOCOL_VERSION]).await.unwrap();
    assert_eq!(restarted.pending_confirmation().await, Ok(false));
    assert_eq!(updater.apply().await, Ok(ApplyStatus::Unchanged));
    assert_eq!(fixture.active_binary(), NEW);
}

#[tokio::test]
async fn refuses_incompatible_manifests_and_damaged_downloads_without_publishing() {
    let fixture = Fixture::new().await;
    let updater = &fixture.updater;
    updater.welcome(&[PROTOCOL_VERSION]).await.unwrap();
    for (field, value, error) in [
        ("target", json!("other-target"), Error::BuildMismatch),
        ("features", json!(["boat"]), Error::BuildMismatch),
        ("protocolVersion", json!(2), Error::Protocol),
        ("version", json!("0.9.0"), Error::Downgrade),
    ] {
        let mut payload = release();
        payload[field] = value;
        fixture.serve_release(payload, NEW).await;
        assert_eq!(updater.check_now().await, Err(error), "{field}");
    }
    assert_eq!(fixture.requests.lock().await.len(), 4);
    fixture.serve_release(release(), b"short").await;
    assert_eq!(updater.check_now().await, Err(Error::Part));
    assert_eq!(updater.apply().await, Ok(ApplyStatus::Unchanged));
    assert_eq!(fixture.active_binary(), ORIGINAL);
}
