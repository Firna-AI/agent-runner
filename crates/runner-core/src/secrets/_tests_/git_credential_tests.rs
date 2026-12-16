//! Backpressure during the authenticated Git credential reply.

use std::sync::Arc;

use runner_protocol::credentials::{GatewayCredential, LoginKind};
use runner_protocol::ids::{ThreadId, TurnId};
use runner_protocol::sensitive::SensitiveString;
use runner_protocol::turn_events::TurnContext;
use tokio::io::{AsyncReadExt, duplex};
use tokio::sync::watch;
use unimock::{MockFn, Unimock, matching};

use crate::git_credentials::GatewayMock;
use crate::secrets::{HelperCommands, Tools};
use crate::services::Services;

#[tokio::test]
async fn turn_close_discards_a_blocked_git_credential_reply() {
    let gateway = Unimock::new(
        GatewayMock::request
            .next_call(matching!(_, _))
            .returns(Some(SensitiveString::new("fixture-github-token"))),
    );
    let services = Services {
        git_credentials: Some(Arc::new(gateway)),
        ..Services::default()
    };
    let credential = GatewayCredential {
        gateway_url: "https://gateway.example/v1/model/claude".to_owned(),
        token: SensitiveString::new("fixture-turn-token"),
        login_kind: LoginKind::Token,
        account: None,
        prompt_cache_ttl: None,
        git_credential_url: Some("https://gateway.example/v1/git/credential".to_owned()),
    };
    let turn = TurnContext {
        thread_id: ThreadId::new("thread").unwrap(),
        turn_id: TurnId::new("git").unwrap(),
    };
    let tools = Tools::new(HelperCommands::new(Default::default()), Default::default());
    let config = tools.config();
    let (_stop, stop) = watch::channel(false);
    let process = tools
        .activate(
            &config,
            turn,
            Arc::from([]),
            Some(credential),
            stop,
            &services.filter,
        )
        .unwrap();
    process.ready();
    let session = tools.authenticate(&config.key()).unwrap();
    let (mut reader, mut writer) = duplex(1);
    let send = async move { session.write_git_credential(&services, &mut writer).await };
    tokio::pin!(send);

    assert_eq!(
        tokio::select! {
            biased;
            _ = &mut send => panic!("reply completed before its first byte was read"),
            result = reader.read_u8() => result.unwrap(),
        },
        b'{'
    );

    let mut remainder = Vec::new();
    let (received, sent) = tokio::join!(biased;
        async {
            process.close().await;
            reader.read_to_end(&mut remainder).await
        },
        send,
    );
    sent.unwrap();
    assert_eq!(received.unwrap(), 0, "bytes written after turn closure");
}
