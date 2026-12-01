//! Scratch installations and signed loopback feeds for updater integration.

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::sync::Arc;

use base64::{Engine, engine::general_purpose::STANDARD};
use data_encoding::HEXLOWER;
use ring::digest::{SHA256, digest};
use ring::signature::{Ed25519KeyPair, KeyPair};
use runner_core::protocol::handshake::Release;
use semver::Version;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use url::Url;

use crate::ReleaseUpdater;
use crate::install::Install;
use crate::manifest::{Build, Key};
use crate::process::SystemProcess;

pub(super) const ORIGINAL: &[u8] = b"previous runner executable";
pub(super) const NEW: &[u8] = b"new runner executable";
const AGENT: &[u8] = b"unchanged agent part";
const ORIGIN_VERSION: &str = "1.0.0";
pub(super) const NEW_VERSION: &str = "1.1.0";
const TARGET: &str = "test-target";
const FEATURES: &[&str] = &["boat", "org-skills"];

pub(super) struct Fixture {
    _root: TempDir,
    key: Ed25519KeyPair,
    server: JoinHandle<()>,
    responses: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    pub(super) requests: Arc<Mutex<Vec<String>>>,
    base_url: Url,
    pub(super) updater: ReleaseUpdater,
}

impl Fixture {
    pub(super) async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let install = Install::new(root.path().to_path_buf()).unwrap();
        let current = install.release(&Version::parse(ORIGIN_VERSION).unwrap());
        fs::create_dir_all(&current).unwrap();
        fs::create_dir(install.staged_path()).unwrap();
        fs::create_dir(install.status_path()).unwrap();
        fs::write(current.join("agent-runner"), ORIGINAL).unwrap();
        fs::write(current.join("claude"), AGENT).unwrap();
        symlink(
            current.strip_prefix(&install.root).unwrap(),
            install.root.join("current"),
        )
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

    pub(super) fn restarted(&self) -> ReleaseUpdater {
        self.running(NEW_VERSION)
    }

    pub(super) fn running(&self, version: &str) -> ReleaseUpdater {
        updater(
            self.updater.install.clone(),
            &self.key,
            self.base_url.clone(),
            version,
        )
    }

    pub(super) async fn serve_release(&self, payload: Value, binary: &[u8]) {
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

    pub(super) fn active_binary(&self) -> Vec<u8> {
        fs::read(self.updater.install.root.join("current/agent-runner")).unwrap()
    }

    pub(super) fn staged_binary(&self) -> std::path::PathBuf {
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

pub(super) fn release() -> Value {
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
