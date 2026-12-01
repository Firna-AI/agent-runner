//! Supervisor startup with self-update turned off.

#![cfg(target_os = "linux")]

use std::fs;
use std::path::PathBuf;
use std::process::Command;

struct TestConfig(PathBuf);

impl Drop for TestConfig {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[test]
fn supervised_start_can_continue_with_updates_disabled() {
    let config = TestConfig(
        PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("disabled-update-{}.toml", std::process::id())),
    );
    fs::write(
        &config.0,
        "roots = []\n\n[runner]\nid = 'test'\nstate_file = 'state.json'\n\n[update]\nenabled = false\n",
    )
    .unwrap();
    let run = |options: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_agent-runner"))
            .args(["update", "apply", "--config"])
            .arg(&config.0)
            .args(options)
            .output()
            .unwrap()
    };
    let manual = run(&[]);
    assert_eq!(manual.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(manual.stderr).unwrap().trim_end(),
        "[runner-update] self-update is disabled"
    );
    let startup = run(&["--startup"]);
    assert_eq!(startup.status.code(), Some(0));
    assert_eq!(
        String::from_utf8(startup.stderr).unwrap().trim_end(),
        "[runner-update] self-update is disabled"
    );
}
