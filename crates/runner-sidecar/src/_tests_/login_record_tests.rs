//! Provider defaults and validation for OAuth login records.

use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turns::Agent;
use runner_protocol::wire::Timestamp;

use crate::error::Error;
use crate::logins::{GitHubLogin, ModelCredential, ModelLogin, Tokens};
use crate::oauth::provider::RefreshRequest;

use super::{Credential, LoginRecord, check_login};

#[test]
fn omitted_oauth_settings_resolve_provider_defaults() {
    for (agent, account_id, url, client_id) in [
        (
            Agent::Claude,
            None,
            "https://platform.claude.com/v1/oauth/token",
            "9d1c250a-e61b-44d9-88ed-5944d1962f5e",
        ),
        (
            Agent::Codex,
            Some("chatgpt-account"),
            "https://auth.openai.com/oauth/token",
            "app_EMoamEEZ73f0CkXaXp7hrann",
        ),
    ] {
        let login = model_login(agent, account_id, None);
        check_login(LoginRecord::Model(&login)).unwrap();
        let Credential::OAuth(request, _) = login.credential().unwrap() else {
            panic!("expected an OAuth request for {agent:?}");
        };
        assert_eq!(request.endpoint.as_str(), url, "{agent:?}");
        assert_eq!(request.client_id, client_id, "{agent:?}");
    }

    let login = github_login("fixture-app");
    check_login(LoginRecord::GitHub(&login)).unwrap();
    let request = RefreshRequest::github(&login).unwrap();
    assert_eq!(
        request.endpoint.as_str(),
        "https://github.com/login/oauth/access_token"
    );
    assert_eq!(request.client_id, "fixture-app");
}

#[test]
fn explicitly_empty_oauth_client_ids_fail_record_validation() {
    let model = model_login(Agent::Claude, None, Some(""));
    let github = github_login("");
    for login in [LoginRecord::Model(&model), LoginRecord::GitHub(&github)] {
        assert!(matches!(check_login(login), Err(Error::Settings)));
    }
}

fn model_login(agent: Agent, account_id: Option<&str>, client_id: Option<&str>) -> ModelLogin {
    ModelLogin {
        agent,
        upstream: None,
        credential: ModelCredential::OAuth {
            tokens: tokens(),
            account_id: account_id.map(str::to_owned),
            refresh_url: None,
            client_id: client_id.map(str::to_owned),
        },
    }
}

fn github_login(client_id: &str) -> GitHubLogin {
    GitHubLogin {
        tokens: tokens(),
        client_id: client_id.to_owned(),
        client_secret: SensitiveString::new("fixture-client-secret"),
        refresh_url: None,
    }
}

fn tokens() -> Tokens {
    Tokens {
        access_token: SensitiveString::new("fixture-access"),
        refresh_token: SensitiveString::new("fixture-refresh"),
        expires_at: Timestamp::from_millis(0).unwrap(),
    }
}
