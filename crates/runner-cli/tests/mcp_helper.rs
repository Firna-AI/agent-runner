//! Exercise the binary's registered MCP helper against a private Unix socket.

use std::process::Stdio;
use std::time::Duration;

use runner_core::HelperCommands;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::UnixListener;
use tokio::process::{ChildStdout, Command};
use tokio::time::timeout;

type Replies = Lines<BufReader<ChildStdout>>;

#[tokio::test]
async fn registered_mcp_helper_relays_tools_and_reports_an_unreachable_socket() {
    let directory = TempDir::new().unwrap();
    let socket = directory.path().join("runner.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let commands = HelperCommands::new(env!("CARGO_BIN_EXE_agent-runner").into());
    let mut helper = Command::new(commands.program())
        .args(commands.mcp_args())
        .env_clear()
        .env("AGENT_RUNNER_SOCKET", &socket)
        .env("AGENT_RUNNER_KEY", "test-process-key")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();

    let output = timeout(Duration::from_secs(10), async {
        let mut replies = BufReader::new(helper.stdout.take().unwrap()).lines();
        {
            let mut input = helper.stdin.take().unwrap();
            let initialize = json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-11-25",
                    "capabilities": {},
                    "clientInfo": {"name": "test", "version": "1"}
                }
            });
            let sent = input.write_all(format!("{initialize}\n").as_bytes()).await;
            assert!(sent.is_ok(), "could not send initialize: {sent:?}");
            assert_eq!(
                read_reply(&mut replies).await,
                Some(json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "result": {
                        "protocolVersion": "2025-11-25",
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "agent-runner", "version": env!("CARGO_PKG_VERSION")}
                    }
                }))
            );
            input
                .write_all(
                    b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n\
                      {\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n",
                )
                .await
                .unwrap();
            check_tool_list(listener, &mut replies).await;

            input
                .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/list\"}\n")
                .await
                .unwrap();
            assert_eq!(
                read_reply(&mut replies).await,
                Some(json!({
                    "jsonrpc": "2.0",
                    "id": 3,
                    "error": {
                        "code": -32603,
                        "message": "[runner-core/mcp] the runner could not handle the request"
                    }
                }))
            );
        }
        assert_eq!(read_reply(&mut replies).await, None);
        helper.wait_with_output().await.unwrap()
    })
    .await
    .expect("MCP helper exchange stalled");
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(output.stderr, b"");
}

async fn check_tool_list(listener: UnixListener, replies: &mut Replies) {
    let stream = tokio::select! {
        result = listener.accept() => Ok(result.unwrap().0),
        reply = read_reply(replies) => Err(reply),
    }
    .expect("tools/list must reach the private socket before the helper replies");
    let mut socket = BufReader::new(stream);
    let mut request = String::new();
    socket.read_line(&mut request).await.unwrap();
    assert_eq!(
        request,
        "{\"key\":\"test-process-key\",\"operation\":{\"type\":\"list\"}}\n"
    );
    socket
        .write_all(
            b"{\"type\":\"tools\",\"data\":[{\"name\":\"lookup\",\"description\":\"Look up a fixture.\",\
              \"inputSchema\":{\"type\":\"object\"}}]}\n",
        )
        .await
        .unwrap();
    assert_eq!(
        read_reply(replies).await,
        Some(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "result": {"tools": [
                {
                    "name": "run_with_secrets",
                    "description": "Request approval to run one shell command with secrets. Read each secret from its named environment variable. Keep values out of output, files, and answers.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "secrets": {"type": "array", "items": {"type": "string"}},
                            "command": {"type": "string"},
                            "reason": {"type": "string"}
                        },
                        "required": ["secrets", "command"]
                    }
                },
                {
                    "name": "lookup",
                    "description": "Look up a fixture.",
                    "inputSchema": {"type": "object"}
                }
            ]}
        }))
    );
}

async fn read_reply(replies: &mut Replies) -> Option<Value> {
    replies
        .next_line()
        .await
        .unwrap()
        .map(|line| serde_json::from_str(&line).unwrap())
}
