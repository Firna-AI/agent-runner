//! MCP requests, initialization, and tool result formatting.

use runner_protocol::backend_tools::BackendTool;
use runner_protocol::ids::BackendToolName;
use runner_protocol::json::repair_lone_surrogates;
use runner_protocol::sensitive::JsonObject;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Number, Value, json};

use super::config::RunnerMcp;
use super::wire::{Operation, SECRET_TOOL, SecretInput, SocketReply, ToolError};

const LATEST_VERSION: &str = "2025-11-25";

#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum Id {
    Integer(Number),
    String(String),
}

#[derive(Deserialize)]
enum Version {
    #[serde(rename = "2.0")]
    V2,
}

#[derive(Deserialize)]
struct Request {
    #[serde(rename = "jsonrpc")]
    _version: Version,
    #[serde(default, deserialize_with = "request_id")]
    id: Option<Id>,
    method: String,
    params: Option<Value>,
}

fn request_id<'de, D: Deserializer<'de>>(decoder: D) -> Result<Option<Id>, D::Error> {
    Id::deserialize(decoder).map(Some)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Initialize {
    protocol_version: String,
    #[serde(rename = "capabilities")]
    _capabilities: JsonObject,
    #[serde(rename = "clientInfo")]
    _client_info: ClientInfo,
}

#[derive(Deserialize)]
struct ClientInfo {
    #[serde(rename = "name")]
    _name: String,
    #[serde(rename = "version")]
    _version: String,
}

#[derive(Deserialize)]
struct Call {
    name: BackendToolName,
    #[serde(default)]
    arguments: JsonObject,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cancel {
    request_id: Id,
}

#[derive(Default, PartialEq, Eq)]
pub(super) enum Phase {
    #[default]
    New,
    Initialized,
    Ready,
}

pub(super) enum Action {
    Ignore,
    Reply(Value),
    Cancel(Id),
    Invoke(Id, Operation),
}

impl Phase {
    pub(super) fn request(&mut self, frame: &[u8]) -> Action {
        let repaired = repair_lone_surrogates(frame);
        let request = match serde_json::from_slice::<Request>(&repaired) {
            Ok(request) => request,
            Err(error) if error.is_syntax() || error.is_eof() => {
                return Action::Reply(error_reply(None, -32700, "Invalid JSON."));
            }
            Err(_) => return Action::Reply(error_reply(None, -32600, "Invalid JSON-RPC request.")),
        };
        let Some(id) = request.id else {
            return match request.method.as_str() {
                "notifications/initialized" if *self == Self::Initialized => {
                    *self = Self::Ready;
                    Action::Ignore
                }
                "notifications/cancelled" => request
                    .params
                    .and_then(|params| serde_json::from_value::<Cancel>(params).ok())
                    .map_or(Action::Ignore, |cancel| Action::Cancel(cancel.request_id)),
                _ => Action::Ignore,
            };
        };
        let params = request.params.unwrap_or(Value::Null);
        if !params.is_null() && !params.is_object() {
            return Action::Reply(invalid_params(id));
        }
        match request.method.as_str() {
            "initialize" if *self == Self::New => {
                let Ok(init) = serde_json::from_value::<Initialize>(params) else {
                    return Action::Reply(invalid_params(id));
                };
                *self = Self::Initialized;
                Action::Reply(success(
                    id,
                    json!({
                        "protocolVersion": supported_version(&init.protocol_version),
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": RunnerMcp::NAME, "version": env!("CARGO_PKG_VERSION")}
                    }),
                ))
            }
            "ping" => Action::Reply(success(id, json!({}))),
            _ if *self != Self::Ready => Action::Reply(error_reply(
                Some(id),
                -32600,
                "Initialize the runner server first.",
            )),
            "tools/list" => Action::Invoke(id, Operation::List),
            "tools/call" => call(id, params),
            _ => Action::Reply(error_reply(Some(id), -32601, "Method not found.")),
        }
    }
}

fn supported_version(requested: &str) -> &str {
    match requested {
        "2024-11-05" | "2025-03-26" | "2025-06-18" | LATEST_VERSION => requested,
        _ => LATEST_VERSION,
    }
}

fn call(id: Id, params: Value) -> Action {
    let Ok(call) = serde_json::from_value::<Call>(params) else {
        return Action::Reply(invalid_params(id));
    };
    if call.name.as_str() != SECRET_TOOL {
        return Action::Invoke(
            id,
            Operation::Backend {
                name: call.name,
                input: call.arguments,
            },
        );
    }
    let Ok(input) =
        serde_json::from_value::<SecretInput>(Value::Object(call.arguments.fields().clone()))
    else {
        return Action::Reply(tool_reply(id, ToolError::SecretNames.to_string(), true));
    };
    if let Err(error) = input.validate() {
        return Action::Reply(tool_reply(id, error.to_string(), true));
    }
    Action::Invoke(id, Operation::Secret { input })
}

pub(super) fn reply(id: Id, list: bool, reply: SocketReply) -> Value {
    match (list, reply) {
        (true, SocketReply::Tools(tools)) => tools_reply(id, tools),
        (false, SocketReply::Backend(reply)) => tool_reply(id, reply.text, reply.is_error),
        (false, SocketReply::Secret(reply)) => match serde_json::to_string(&reply) {
            Ok(text) => tool_reply(id, text, false),
            Err(_) => tool_reply(id, ToolError::Unavailable.to_string(), true),
        },
        (false, SocketReply::Error(error)) => tool_reply(id, error.to_string(), true),
        (true, SocketReply::Error(error)) => error_reply(Some(id), -32603, &error.to_string()),
        _ => error_reply(
            Some(id),
            -32603,
            "The runner returned an unexpected response.",
        ),
    }
}

fn tools_reply(id: Id, tools: Vec<BackendTool>) -> Value {
    let mut catalog = vec![json!({
        "name": SECRET_TOOL,
        "description": "Request approval to run one shell command with secrets. Read each secret from its named environment variable. Keep values out of output, files, and answers.",
        "inputSchema": {
            "type": "object",
            "properties": {"secrets": {"type": "array", "items": {"type": "string"}}, "command": {"type": "string"}, "reason": {"type": "string"}},
            "required": ["secrets", "command"]
        }
    })];
    catalog.extend(tools.into_iter().map(|tool| json!(tool)));
    success(id, json!({"tools": catalog}))
}

fn tool_reply(id: Id, text: String, is_error: bool) -> Value {
    success(
        id,
        json!({"content": [{"type": "text", "text": text}], "isError": is_error}),
    )
}

fn invalid_params(id: Id) -> Value {
    error_reply(Some(id), -32602, "Invalid request parameters.")
}

pub(super) fn error_reply(id: Option<Id>, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn success(id: Id, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Action, Id, Phase};
    use crate::secrets::wire::Operation;

    #[test]
    fn mcp_tool_call_receives_repaired_arguments() {
        let frame = br#"{"jsonrpc":"2.0","id":"call-1","method":"tools/call",
            "params":{"name":"test-tool","arguments":{"text":"before\udfff after"}}}"#;
        let Action::Invoke(Id::String(id), Operation::Backend { name, input }) =
            Phase::Ready.request(frame)
        else {
            panic!("expected a backend tool invocation");
        };
        assert_eq!(id, "call-1");
        assert_eq!(name.as_str(), "test-tool");
        assert_eq!(input.fields().get("text"), Some(&json!("before� after")));
    }
}
