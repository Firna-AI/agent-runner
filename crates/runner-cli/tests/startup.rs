//! Release identity and credential warnings at CLI startup.

use std::fs;
use std::process::{Command, Output};

use runner_core::protocol::codec::{self, Message};
use tempfile::TempDir;

#[test]
fn startup_warns_once_for_login_names_without_printing_values() {
    for (inherited, file, expected) in [
        (Some("GH_TOKEN"), "EDITOR=fixture\n", 1),
        (None, "export OPENAI_API_KEY='fixture-file-login'\n", 1),
        (
            Some("GITHUB_TOKEN"),
            "GH_ENTERPRISE_TOKEN=fixture-file-login\n",
            1,
        ),
        (Some("CODEX_HOME"), "EDITOR=fixture\n", 0),
    ] {
        let stderr = String::from_utf8(run(inherited, file, false).stderr).unwrap();
        assert_eq!(
            stderr.matches("login variables").count(),
            expected,
            "{inherited:?}"
        );
        assert!(!stderr.contains("fixture-host-login"));
        assert!(!stderr.contains("fixture-file-login"));
    }
}

#[test]
fn startup_omits_login_warning_when_machine_login_is_enabled() {
    let output = run(None, "ANTHROPIC_API_KEY=fixture-file-login\n", true);
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(stderr.matches("login variables").count(), 0);
}

#[test]
fn hello_reports_compiled_release_features() {
    let output = run(None, "", false);
    let line = output.stdout.split(|&byte| byte == b'\n').next().unwrap();
    let Message::Hello(hello) = codec::decode(line).unwrap() else {
        panic!("expected hello");
    };
    assert_eq!(
        hello.release.features.iter().any(|name| name == "live"),
        cfg!(feature = "live")
    );
}

fn run(inherited: Option<&str>, file: &str, machine_login: bool) -> Output {
    let root = TempDir::new().unwrap();
    let config = root.path().join("runner.toml");
    let directory = toml::Value::String(root.path().display().to_string());
    let machine_login = if machine_login {
        "machine_login = true\n"
    } else {
        ""
    };
    fs::write(
        &config,
        format!(
            "[runner]\nid = 'test'\nstate_file = 'state.json'\n\
             [connection]\ntransport = 'stdio'\n\
             [agents]\nenv_file = 'agent.env'\n{machine_login}\
             [[roots]]\nid = 'repo'\npath = {directory}\n",
        ),
    )
    .unwrap();
    fs::write(root.path().join("agent.env"), file).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_agent-runner"));
    command
        .args(["run", "--config"])
        .arg(config)
        .current_dir(root.path())
        .env_clear();
    if let Some(name) = inherited {
        command.env(name, "fixture-host-login");
    }
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}
