//! An in-memory stdio client for the real MCP proxy and Unix socket.

use std::collections::BTreeMap;
use std::ffi::OsString;

use runner_core::protocol::sensitive::SensitiveString;
use runner_core::{McpServer, RunnerMcp, StdioMcp};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, duplex, split};
use tokio::task::JoinHandle;

use crate::support::bounded;

pub(super) struct Mcp {
    client: BufReader<DuplexStream>,
    pub(super) key: SensitiveString,
    task: JoinHandle<()>,
}

impl Mcp {
    pub(super) fn start(config: &RunnerMcp) -> Self {
        config
            .set_agent_environment(BTreeMap::from([(
                OsString::from("MCP_TEST_ENV"),
                OsString::from("from-agent"),
            )]))
            .unwrap();
        let key = config.env().remove("AGENT_RUNNER_KEY").unwrap();
        Self::using_key(config, key)
    }

    pub(super) fn using_key(config: &RunnerMcp, key: SensitiveString) -> Self {
        let server = StdioMcp::new(config.socket_path().to_owned(), key.clone());
        let (client, peer) = duplex(16 * 1024);
        let (input, mut output) = split(peer);
        let task = tokio::spawn(async move {
            server
                .serve(&mut BufReader::new(input), &mut output)
                .await
                .unwrap();
        });
        Self {
            client: BufReader::new(client),
            key,
            task,
        }
    }

    pub(super) async fn initialize(&mut self) {
        self.write(json!({"jsonrpc":"2.0", "id":1, "method":"initialize", "params":{
            "protocolVersion":"2025-11-25", "capabilities":{}, "clientInfo":{"name":"test", "version":"1"}
        }})).await;
        let reply = self.reply().await;
        assert_eq!(reply["result"]["protocolVersion"], "2025-11-25");
        self.write(json!({"jsonrpc":"2.0", "method":"notifications/initialized"}))
            .await;
    }

    pub(super) async fn call(&mut self, id: u64, name: &str, arguments: Value) {
        self.write(
            json!({"jsonrpc":"2.0", "id":id, "method":"tools/call", "params":{
                "name":name, "arguments":arguments
            }}),
        )
        .await;
    }

    pub(super) async fn list(&mut self, id: u64) -> Value {
        self.write(json!({"jsonrpc":"2.0", "id":id, "method":"tools/list"}))
            .await;
        let reply = self.reply().await;
        assert_eq!(reply["id"], id);
        reply
    }

    pub(super) async fn write(&mut self, request: Value) {
        bounded(
            self.client
                .write_all((request.to_string() + "\n").as_bytes()),
        )
        .await
        .unwrap();
    }

    pub(super) async fn reply(&mut self) -> Value {
        let mut line = String::new();
        bounded(self.client.read_line(&mut line)).await.unwrap();
        serde_json::from_str(&line).unwrap()
    }

    pub(super) async fn secret_reply(&mut self, id: u64) -> Value {
        let reply = self.reply().await;
        assert_eq!(reply["id"], id);
        serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    pub(super) async fn close(mut self) {
        self.client.shutdown().await.unwrap();
        bounded(self.task).await.unwrap();
    }
}
