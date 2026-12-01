//! Open the root conversation and fork it across a model-provider change.

use std::path::PathBuf;

use runner_core::AgentError;
use runner_core::protocol::credentials::parse_gateway_url;
use runner_core::protocol::sensitive::SensitiveString;
use serde_json::json;

use super::config::Login;
use super::events::Events;
use super::rpc::{Fault, Rpc};
use super::wire::requests::{
    AskForApproval, ClientInfo, InitializeCapabilities, InitializeParams, LoginAccountParams,
    SandboxMode, ThreadForkParams, ThreadReadParams, ThreadResumeParams, ThreadStartParams,
};
use super::wire::responses::{
    ConfigRequirementsReadResponse, LoginAccountResponse, ThreadResponse,
};

pub(super) struct Setup {
    pub(super) login: Login,
    pub(super) token: Option<SensitiveString>,
    pub(super) directory: PathBuf,
    pub(super) instructions: Option<String>,
    pub(super) conversation: Option<String>,
}

impl Setup {
    pub(super) async fn connect(
        &mut self,
        rpc: &mut Rpc<'_>,
        events: &mut Events,
        model: &str,
    ) -> Result<String, AgentError> {
        let params = InitializeParams {
            client_info: ClientInfo {
                name: "agent-runner".into(),
                version: env!("CARGO_PKG_VERSION").into(),
            },
            capabilities: InitializeCapabilities {
                experimental_api: true,
            },
        };
        rpc.control(events, "initialize", &params)
            .await
            .or(Err(AgentError::Failed))?;
        rpc.initialized().await.or(Err(AgentError::Failed))?;
        self.authenticate(rpc, events).await?;

        match &self.conversation {
            Some(thread_id) => self.restore(rpc, events, model, thread_id).await,
            None => {
                let params = self.thread_start(model);
                let response: ThreadResponse = rpc
                    .call(events, "thread/start", &params)
                    .await
                    .or(Err(AgentError::Failed))?;
                Ok(response.thread.id)
            }
        }
    }

    async fn authenticate(
        &mut self,
        rpc: &mut Rpc<'_>,
        events: &mut Events,
    ) -> Result<(), AgentError> {
        if let Some(expected) = &self.login.chatgpt_url {
            rpc.control(events, "account/read", &json!({}))
                .await
                .or(Err(AgentError::Failed))?;
            let config: ConfigRequirementsReadResponse = rpc
                .call(events, "configRequirements/read", &json!({}))
                .await
                .or(Err(AgentError::Failed))?;
            if let Some(address) = config
                .requirements
                .and_then(|requirements| requirements.chatgpt_base_url)
                && parse_gateway_url(&address)
                    .is_none_or(|url| url.as_str().trim_end_matches('/') != expected)
            {
                return Err(AgentError::Failed);
            }
        } else {
            let api_key = self.token.take().ok_or(AgentError::Failed)?;
            let params = LoginAccountParams::ApiKey { api_key };
            let response: LoginAccountResponse = rpc
                .call(events, "account/login/start", &params)
                .await
                .or(Err(AgentError::Failed))?;
            if !matches!(response, LoginAccountResponse::ApiKey) {
                return Err(AgentError::Failed);
            }
        }
        Ok(())
    }

    async fn restore(
        &self,
        rpc: &mut Rpc<'_>,
        events: &mut Events,
        model: &str,
        thread_id: &str,
    ) -> Result<String, AgentError> {
        let params = ThreadReadParams {
            thread_id: thread_id.to_owned(),
            include_turns: false,
        };
        let saved: Option<ThreadResponse> = match rpc.call(events, "thread/read", &params).await {
            Ok(thread) => Some(thread),
            Err(Fault::Peer | Fault::ProviderMismatch | Fault::InactiveTurn) => None,
            Err(Fault::Transport) => return Err(AgentError::ResumeFailed),
        };
        let provider_changed = saved
            .and_then(|saved| saved.thread.model_provider)
            .is_some_and(|provider| provider != self.login.provider);
        if !provider_changed {
            let start = self.thread_start(model);
            let params = ThreadResumeParams {
                thread_id: thread_id.to_owned(),
                exclude_turns: true,
                model: start.model,
                model_provider: start.model_provider,
                cwd: start.cwd,
                developer_instructions: start.developer_instructions,
                approval_policy: start.approval_policy,
                sandbox: start.sandbox,
            };
            match rpc
                .call::<ThreadResponse, _>(events, "thread/resume", &params)
                .await
            {
                Ok(response) => return Ok(response.thread.id),
                Err(Fault::ProviderMismatch) => {}
                Err(_) => return Err(AgentError::ResumeFailed),
            }
        }
        let start = self.thread_start(model);
        let params = ThreadForkParams {
            thread_id: thread_id.to_owned(),
            exclude_turns: true,
            model: start.model,
            model_provider: start.model_provider,
            cwd: start.cwd,
            developer_instructions: start.developer_instructions,
            approval_policy: start.approval_policy,
            sandbox: start.sandbox,
        };
        let response: ThreadResponse = rpc
            .call(events, "thread/fork", &params)
            .await
            .or(Err(AgentError::ResumeFailed))?;
        Ok(response.thread.id)
    }

    fn thread_start(&self, model: &str) -> ThreadStartParams {
        ThreadStartParams {
            model: model.to_owned(),
            model_provider: self.login.provider.to_owned(),
            cwd: self.directory.to_string_lossy().into_owned(),
            developer_instructions: self.instructions.clone(),
            approval_policy: AskForApproval::Never,
            sandbox: SandboxMode::DangerFullAccess,
        }
    }
}
