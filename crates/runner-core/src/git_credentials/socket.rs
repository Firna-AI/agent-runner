//! Git credential exchange on the private runner socket.

use std::env;
use std::path::Path;
use std::time::Duration;

use runner_protocol::sensitive::SensitiveString;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::UnixStream;

const REPLY_LIMIT: u64 = 64 * 1024;

#[derive(Serialize)]
struct Request<'a> {
    key: &'a SensitiveString,
    operation: Operation,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Operation {
    GitCredential,
}

#[derive(Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
enum Reply {
    GitCredential(Option<SensitiveString>),
}

/// Fetch a GitHub token through the socket and key given to the agent process.
pub async fn request_from_environment() -> Option<SensitiveString> {
    let path = env::var_os("AGENT_RUNNER_SOCKET")?;
    let key = SensitiveString::new(env::var("AGENT_RUNNER_KEY").ok()?);
    if key.expose().is_empty() {
        return None;
    }
    tokio::time::timeout(Duration::from_secs(35), request(Path::new(&path), &key))
        .await
        .ok()
        .flatten()
}

async fn request(path: &Path, key: &SensitiveString) -> Option<SensitiveString> {
    let mut outgoing = serde_json::to_vec(&Request {
        key,
        operation: Operation::GitCredential,
    })
    .ok()?;
    outgoing.push(b'\n');
    let mut connection = UnixStream::connect(path).await.ok()?;
    connection.write_all(&outgoing).await.ok()?;

    let mut reader = BufReader::new(connection.take(REPLY_LIMIT));
    let mut incoming = Vec::new();
    reader.read_until(b'\n', &mut incoming).await.ok()?;
    if incoming.last() != Some(&b'\n') {
        return None;
    }
    let Reply::GitCredential(token) = serde_json::from_slice(&incoming).ok()?;
    token
}
