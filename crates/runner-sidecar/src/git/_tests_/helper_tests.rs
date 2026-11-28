//! Git input and output with a mocked private runner connection.

use runner_protocol::sensitive::SensitiveString;
use unimock::{MockFn as _, Unimock, matching};

use super::{RunnerMock, execute};

#[tokio::test]
async fn writes_only_the_credential_for_https_github() {
    let runner = Unimock::new(
        RunnerMock::token
            .next_call(matching!())
            .returns(Some(SensitiveString::new("test-github-token"))),
    );
    let mut output = Vec::new();
    execute(
        "get",
        b"protocol=https\nhost=github.com\npath=owner/repo\n\n".as_slice(),
        &mut output,
        &runner,
    )
    .await
    .unwrap();
    assert_eq!(
        output,
        b"username=x-access-token\npassword=test-github-token\n\n"
    );
}

#[tokio::test]
async fn token_mode_prints_only_the_token() {
    let runner = Unimock::new(
        RunnerMock::token
            .next_call(matching!())
            .returns(Some(SensitiveString::new("test-cli-token"))),
    );
    let mut output = Vec::new();
    execute("token", b"".as_slice(), &mut output, &runner)
        .await
        .unwrap();
    assert_eq!(output, b"test-cli-token\n");
}

#[tokio::test]
async fn ignores_store_erase_and_non_github_requests() {
    let runner = Unimock::new(());
    for (operation, input) in [
        ("store", "protocol=https\nhost=github.com\n\n"),
        ("erase", "protocol=https\nhost=github.com\n\n"),
        ("get", "protocol=http\nhost=github.com\n\n"),
        ("get", "protocol=https\nhost=github.com.example\n\n"),
        (
            "get",
            "protocol=https\nhost=github.com\nhost=example.com\n\n",
        ),
    ] {
        let mut output = Vec::new();
        execute(operation, input.as_bytes(), &mut output, &runner)
            .await
            .unwrap();
        assert_eq!(output, b"", "{operation} {input}");
    }
}
