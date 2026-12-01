//! The opt-in first-start command with a local fixture and a developer smoke test.

#![cfg(feature = "live")]

use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::time::timeout;

#[tokio::test]
async fn measure_reads_file_and_piped_logins_and_reports_only_timing() {
    let dir = tempfile::tempdir().unwrap();
    let config = fixture(
        dir.path(),
        "claude",
        include_str!("fixtures/measure_claude.py"),
    );
    let file = dir.path().join("login");
    fs::write(&file, "fixture-key-value\n").unwrap();

    for (kind, login, piped) in [
        ("api-key", "fixture-key-value", false),
        ("token", "fixture-token-value", true),
    ] {
        let mut command = measure(&config, "claude", "fixture-model", kind, "sample-1", "home");
        let output = if piped {
            let mut child = command.stdin(Stdio::piped()).spawn().unwrap();
            {
                let mut input = child.stdin.take().unwrap();
                input.write_all(login.as_bytes()).await.unwrap();
            }
            timeout(Duration::from_secs(20), child.wait_with_output())
                .await
                .unwrap()
                .unwrap()
        } else {
            timeout(
                Duration::from_secs(20),
                command.arg("--login-file").arg(&file).output(),
            )
            .await
            .unwrap()
            .unwrap()
        };
        let row = assert_sample(output, login);
        assert_eq!(row["environment"], "operator-resumed-sandbox");
        assert_eq!(row["agent"], "claude");
        assert_eq!(row["model"], "fixture-model");
        assert_eq!(row["placement"], "home");
        assert_eq!(row["resumeId"], "sample-1");
    }
    assert!(!dir.path().join("state.json").exists());
    assert!(!dir.path().join("state.json.agents").exists());
}

#[tokio::test]
async fn measure_starts_codex_with_a_native_api_key() {
    let dir = tempfile::tempdir().unwrap();
    let config = fixture(
        dir.path(),
        "codex",
        include_str!("fixtures/measure_codex.py"),
    );
    let login = "fixture-codex-key";
    let file = dir.path().join("login");
    fs::write(&file, login).unwrap();
    let output = timeout(
        Duration::from_secs(20),
        measure(
            &config,
            "codex",
            "fixture-model",
            "api-key",
            "sample-2",
            "system",
        )
        .arg("--login-file")
        .arg(file)
        .output(),
    )
    .await
    .unwrap()
    .unwrap();
    let row = assert_sample(output, login);
    assert_eq!(row["agent"], "codex");
    assert_eq!(row["placement"], "system");
}

fn fixture(directory: &Path, agent: &str, script: &str) -> PathBuf {
    let program = directory.join("fixture-agent");
    fs::write(&program, script).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    let config = directory.join("runner.toml");
    fs::write(
        &config,
        format!(
            "[runner]\nid = 'fixture'\nstate_file = '{}'\n[[roots]]\nid = 'repo'\npath = '{}'\n[agents.{agent}]\npath = '{}'\n",
            directory.join("state.json").display(),
            directory.display(),
            program.display()
        ),
    )
    .unwrap();
    config
}

#[tokio::test]
#[ignore = "requires a freshly resumed host, a pinned agent program, and a developer login file"]
async fn measure_live_agent_after_resume() {
    let config = env::var("AGENT_RUNNER_MEASURE_CONFIG").unwrap();
    let agent = env::var("AGENT_RUNNER_MEASURE_AGENT").unwrap();
    let model = env::var("AGENT_RUNNER_MEASURE_MODEL").unwrap();
    let kind = env::var("AGENT_RUNNER_MEASURE_LOGIN_KIND").unwrap_or_else(|_| "api-key".into());
    let login_file = env::var("AGENT_RUNNER_MEASURE_LOGIN_FILE").unwrap();
    let resume = env::var("AGENT_RUNNER_MEASURE_RESUME_ID").unwrap();
    let placement = env::var("AGENT_RUNNER_MEASURE_PLACEMENT").unwrap();
    let output = measure(
        Path::new(&config),
        &agent,
        &model,
        &kind,
        &resume,
        &placement,
    )
    .arg("--login-file")
    .arg(login_file)
    .output()
    .await
    .unwrap();
    assert!(
        output.status.success(),
        "the live agent must produce a sample"
    );
    let row: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(row["firstTextMs"].is_number());
}

fn measure(
    config: &Path,
    agent: &str,
    model: &str,
    kind: &str,
    resume: &str,
    placement: &str,
) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_agent-runner"));
    command
        .kill_on_drop(true)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .args(["measure", "--config"])
        .arg(config)
        .args(["--agent", agent, "--model", model, "--login-kind", kind])
        .args(["--resume-id", resume, "--placement", placement]);
    command
}

fn assert_sample(output: Output, login: &str) -> Value {
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(!stdout.contains(login) && !stderr.contains(login));
    assert!(output.status.success(), "{stderr}");
    let row: Value = serde_json::from_str(&stdout).unwrap();
    assert!(row["firstProviderEventMs"].is_number());
    assert!(row["firstTextMs"].is_number());
    assert!(row["totalMs"].is_number());
    row
}
