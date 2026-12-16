//! Parse pinned Claude status output and check the machine environment rule.

use std::ffi::OsStr;

use runner_core::protocol::machine_login::MachineLogin;

use super::{allowed, parse_status};

#[test]
fn machine_status_parses_claude_ai_account() {
    assert_eq!(
        parse_status(include_bytes!(
            "../../tests/fixtures/machine_login/claude_ai.json"
        )),
        Some(MachineLogin {
            logged_in: true,
            auth_method: Some("claude.ai".into()),
            api_provider: Some("firstParty".into()),
            email: Some("reader@example.com".into()),
            org_name: Some("Example Org".into()),
            subscription_type: Some("max".into()),
        })
    );
}

#[test]
fn machine_status_parses_api_key_without_account_fields() {
    assert_eq!(
        parse_status(include_bytes!(
            "../../tests/fixtures/machine_login/api_key.json"
        )),
        Some(MachineLogin {
            logged_in: true,
            auth_method: Some("api_key".into()),
            api_provider: Some("firstParty".into()),
            ..MachineLogin::default()
        })
    );
}

#[test]
fn machine_status_parses_logged_out_output() {
    assert_eq!(
        parse_status(include_bytes!(
            "../../tests/fixtures/machine_login/logged_out.json"
        )),
        Some(MachineLogin {
            logged_in: false,
            auth_method: Some("none".into()),
            api_provider: Some("firstParty".into()),
            ..MachineLogin::default()
        })
    );
}

#[test]
fn machine_status_rejects_bad_json_and_missing_logged_in() {
    assert_eq!(parse_status(b"not JSON"), None);
    assert_eq!(parse_status(br#"{"authMethod":"none"}"#), None);
}

#[test]
fn machine_environment_keeps_local_logins_and_excludes_runner_variables() {
    for (name, keep) in [
        ("ANTHROPIC_API_KEY", true),
        ("CLAUDE_CONFIG_DIR", true),
        ("GH_TOKEN", true),
        ("AGENT_RUNNER_X", false),
        ("CLAUDECODE", false),
    ] {
        assert_eq!(allowed(OsStr::new(name)), keep, "{name}");
    }
}
