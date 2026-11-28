//! Process stdio with an inherited stdout file.

use std::env;
use std::fs;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::task::Poll;

use futures::poll;
use runner_protocol::codec;
use runner_transport::stdio;
use tempfile::NamedTempFile;
use tokio::runtime::Builder;
use tokio::sync::oneshot;

use super::common::confirmation;

const CHILD_STDOUT: &str = "RUNNER_TRANSPORT_TEST_CHILD_STDOUT";

#[test]
fn process_stdio_flushes_a_line_in_the_send_poll() {
    let message = confirmation(1);
    let line = String::from_utf8(codec::encode(&message).unwrap()).unwrap();
    if let Some(path) = env::var_os(CHILD_STDOUT) {
        let runner = stdio::process();
        let runtime = Builder::new_current_thread()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        let (started, ready) = oneshot::channel();
        let (release, blocked) = mpsc::channel();
        let blocker = runtime.spawn_blocking(move || {
            started.send(()).unwrap();
            blocked.recv().unwrap();
        });
        let result = runtime.block_on(async {
            ready.await.unwrap();
            let send = runner.send(&message);
            tokio::pin!(send);
            poll!(send.as_mut())
        });
        let stdout = fs::read_to_string(path);
        release.send(()).unwrap();
        runtime.block_on(blocker).unwrap();

        assert_eq!(result, Poll::Ready(Ok(())));
        let stdout = stdout.unwrap();
        assert_eq!(stdout.lines().filter(|wrote| *wrote == line).count(), 1);
        return;
    }

    let stdout = NamedTempFile::new().unwrap();
    let child = Command::new(env::current_exe().unwrap())
        .args([
            "--exact",
            "process_stdio_tests::process_stdio_flushes_a_line_in_the_send_poll",
            "--quiet",
        ])
        .env(CHILD_STDOUT, stdout.path())
        .stdin(Stdio::null())
        .stdout(stdout.reopen().unwrap())
        .output()
        .unwrap();
    let transcript = fs::read_to_string(stdout.path()).unwrap();
    assert!(
        child.status.success(),
        "{transcript}\n{}",
        String::from_utf8_lossy(&child.stderr)
    );
    assert_eq!(transcript.lines().filter(|wrote| *wrote == line).count(), 1);
}
