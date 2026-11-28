//! Command-line Git credential helper with a private runner connection.

use std::process::Stdio;
use std::time::Duration;

use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::UnixListener;
use tokio::process::Command;

#[tokio::test]
async fn git_helper_without_a_live_runner_prints_no_credential() {
    let mut helper = Command::new(env!("CARGO_BIN_EXE_agent-runner"))
        .args(["git-credential", "get"])
        .env_remove("AGENT_RUNNER_SOCKET")
        .env_remove("AGENT_RUNNER_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    helper
        .stdin
        .take()
        .unwrap()
        .write_all(b"protocol=https\nhost=github.com\n\n")
        .await
        .unwrap();
    let output = helper.wait_with_output().await.unwrap();
    assert!(output.status.success(), "{:?}", output.status);
    assert_eq!(output.stdout, b"");
    assert_eq!(output.stderr, b"");
}

#[tokio::test]
async fn git_helper_sends_only_the_process_key_and_prints_the_socket_reply() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("runner.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let helper = Command::new(env!("CARGO_BIN_EXE_agent-runner"))
        .args(["git-credential", "token"])
        .env("AGENT_RUNNER_SOCKET", &path)
        .env("AGENT_RUNNER_KEY", "test-process-key")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let serve = async {
        let (connection, _) = listener.accept().await.unwrap();
        let mut connection = BufReader::new(connection);
        let mut request = String::new();
        connection.read_line(&mut request).await.unwrap();
        assert_eq!(
            request,
            "{\"key\":\"test-process-key\",\"operation\":{\"type\":\"git_credential\"}}\n"
        );
        connection
            .write_all(b"{\"type\":\"git_credential\",\"data\":\"test-github-token\"}\n")
            .await
            .unwrap();
    };
    let ((), output) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(serve, helper.wait_with_output())
    })
    .await
    .unwrap();
    let output = output.unwrap();
    assert!(output.status.success(), "{:?}", output.status);
    assert_eq!(output.stdout, b"test-github-token\n");
    assert_eq!(output.stderr, b"");
}
