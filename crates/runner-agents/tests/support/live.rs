//! A loopback model gateway for opt-in tests of the pinned programs.

use std::env;
use std::path::PathBuf;
use std::time::Duration;

use runner_agents::Driver;
use runner_core::protocol::credentials::{LoginKind, TurnCredential};
use runner_core::protocol::sensitive::SensitiveString;
use runner_core::protocol::turns::{Agent, Effort};
use runner_core::{AgentDriver, AgentEvent, ReplyOutput};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::time::timeout;

use super::support::{request, settings};

const TEXT: &str = "Reply from the local gateway.";

struct Gateway(tokio::task::JoinHandle<()>);

impl Drop for Gateway {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(crate) async fn run(agent: Agent, executable: &str) {
    let binary = PathBuf::from(env::var_os(executable).expect("set the pinned program path"));
    let dir = tempfile::tempdir().unwrap();
    let mut settings = settings(&dir);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (requests, mut seen) = mpsc::unbounded_channel();
    let (model, token) = match agent {
        Agent::Claude => {
            settings.agents.claude.path = Some(binary);
            ("claude-haiku-4-5", "sk-ant-oat01-tt1.local.signature")
        }
        Agent::Codex => {
            settings.agents.codex.path = Some(binary);
            ("gpt-5.4", "sk-tt1.local.signature")
        }
    };
    let _gateway = Gateway(tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let seen = requests.clone();
            tokio::spawn(async move {
                let _ = serve(stream, agent, token, seen).await;
            });
        }
    }));
    let driver = Driver::discover(&settings).await.unwrap();
    assert_eq!(
        driver.offers().first().map(|offer| offer.agent),
        Some(agent)
    );
    let mut request = request(
        &settings,
        agent,
        match agent {
            Agent::Claude => LoginKind::Token,
            Agent::Codex => LoginKind::ApiKey,
        },
    );
    request.choice.model = model.into();
    request.choice.effort = Effort::Low;
    request.choice.fast = false;
    let TurnCredential::Gateway(credential) = &mut request.credential else {
        panic!("expected a gateway turn");
    };
    credential.gateway_url = format!("http://{address}");
    credential.token = SensitiveString::new(token);
    let session = driver.start(request).await.unwrap();
    let result = timeout(Duration::from_secs(45), async {
        let mut answer = None;
        while let Some(event) = session.next().await? {
            match event {
                AgentEvent::Output(ReplyOutput::Completed { text, .. }) => answer = Some(text),
                AgentEvent::Idle => break,
                _ => {}
            }
        }
        Ok::<_, runner_core::AgentError>(answer)
    })
    .await;
    let _ = session.close().await;
    let mut received = Vec::new();
    while let Ok(request) = seen.try_recv() {
        received.push(request);
    }
    assert!(
        matches!(&result, Ok(Ok(Some(text))) if text == TEXT),
        "{result:?}, requests {received:?}"
    );
    let suffix = match agent {
        Agent::Claude => "/v1/messages",
        Agent::Codex => "/responses",
    };
    assert!(
        received.iter().any(|(path, authenticated)| path
            .split('?')
            .next()
            .is_some_and(|path| path.ends_with(suffix))
            && *authenticated),
        "{received:?}"
    );
}

async fn serve(
    stream: TcpStream,
    agent: Agent,
    turn_token: &str,
    seen: mpsc::UnboundedSender<(String, bool)>,
) -> std::io::Result<()> {
    let mut stream = BufReader::new(stream);
    let mut first = String::new();
    stream.read_line(&mut first).await?;
    let mut fields = first.split_ascii_whitespace();
    let method = fields.next().unwrap_or_default();
    let path = fields.next().unwrap_or_default();
    let mut length = 0;
    let mut authenticated = false;
    let mut websocket = false;
    loop {
        let mut line = String::new();
        if stream.read_line(&mut line).await? == 0 || line.trim().is_empty() {
            break;
        }
        if let Some((key, value)) = line.trim().split_once(':') {
            let value = value.trim();
            if key.eq_ignore_ascii_case("content-length") {
                length = value.parse::<usize>().unwrap_or(0);
            } else if key.eq_ignore_ascii_case("authorization")
                || key.eq_ignore_ascii_case("x-api-key")
            {
                authenticated =
                    value == turn_token || value.strip_prefix("Bearer ") == Some(turn_token);
            } else if key.eq_ignore_ascii_case("upgrade") {
                websocket = value.eq_ignore_ascii_case("websocket");
            }
        }
    }
    let mut body = vec![0; length.min(1_048_576)];
    stream.read_exact(&mut body).await?;
    let _ = seen.send((path.into(), authenticated));
    let (status, content_type, body) = if method == "POST"
        && !websocket
        && path.contains("/messages")
        && agent == Agent::Claude
    {
        (
            "200 OK",
            "text/event-stream",
            include_str!("../fixtures/claude_reply.sse"),
        )
    } else if method == "POST" && !websocket && path.contains("/responses") && agent == Agent::Codex
    {
        (
            "200 OK",
            "text/event-stream",
            include_str!("../fixtures/codex_reply.sse"),
        )
    } else {
        ("404 Not Found", "application/json", "{}")
    };
    let body = format!("{body}\n");
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.get_mut().write_all(response.as_bytes()).await?;
    stream.get_mut().shutdown().await
}
