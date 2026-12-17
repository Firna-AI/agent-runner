//! Snapshots for the backend's commands.

use serde_json::json;

use crate::codec::{Message, decode};
use crate::command_budget::CommandClass;

message_snapshot!(
    turn_claude_machine,
    json!({
        "type": "turn",
        "commandId": "cmd-machine",
        "threadId": "thr-1",
        "turnId": "turn-4",
        "choice": {"agent": "claude", "model": "sonnet", "effort": "high", "fast": false},
        "message": {"id": "msg-1", "text": "Review the notes."},
        "credential": {"loginKind": "machine"}
    })
);

#[test]
fn login_check() {
    let fixture = json!({"type": "login.check", "commandId": "c-1", "agent": "claude"});
    let Message::Command(command) = decode(fixture.to_string().as_bytes()).unwrap() else {
        panic!("expected a login check command");
    };
    assert_eq!(command.budget_class(), Some(CommandClass::Ordinary));
    super::assert_wire_snapshot("login_check", fixture);
}

message_snapshot!(
    turn_claude,
    json!({
        "type": "turn",
        "commandId": "cmd-1",
        "threadId": "thr-1",
        "turnId": "turn-3",
        "choice": {"agent": "claude", "model": "sonnet", "effort": "high", "fast": true},
        "message": {"id": "msg-1", "text": "Review the notes."},
        "credential": {
            "gatewayUrl": "https://gateway.example.test/v1/model/claude",
            "token": "example-turn-token",
            "loginKind": "token",
            "promptCacheTtl": "1h",
            "gitCredentialUrl": "https://gateway.example.test/git"
        },
        "attachments": ["notes-1"],
        "instructions": "Keep summaries short.",
        "commitAuthor": {"name": "Ada Example", "email": "ada@example.test"},
        "mcpServers": {
            "local-notes": {
                "command": "/usr/bin/notes", "args": ["--stdio"], "env": {"MODE": "sample"}
            },
            "remote-notes": {
                "url": "https://notes.example.test/mcp", "headers": {"Authorization": "example-header"}
            }
        },
        "notices": [{"id": "note-1", "text": "The notes have changed."}]
    })
);

message_snapshot!(
    turn_codex,
    json!({
        "type": "turn",
        "commandId": "cmd-2",
        "threadId": "thr-2",
        "turnId": "turn-1",
        "choice": {"agent": "codex", "model": "gpt", "effort": "xhigh", "fast": false},
        "message": {"id": "msg-2", "text": "Read the plan."},
        "credential": {
            "gatewayUrl": "https://gateway.example.test/v1/model/codex",
            "token": "example-turn-token",
            "loginKind": "token",
            "account": {
                "accountId": "account-1", "email": "ada@example.test", "planType": "pro", "userId": "user-1"
            }
        }
    })
);

message_snapshot!(
    message,
    json!({
        "type": "message", "commandId": "cmd-3", "threadId": "thr-1", "turnId": "turn-3",
        "message": {"id": "msg-3", "text": "Include the appendix."}, "attachments": ["appendix"]
    })
);

message_snapshot!(
    interrupt,
    json!({
        "type": "interrupt", "commandId": "cmd-4", "threadId": "thr-1", "turnId": "turn-3"
    })
);

message_snapshot!(
    stop,
    json!({
        "type": "stop", "commandId": "cmd-5", "threadId": "thr-1", "turnId": "turn-3"
    })
);

message_snapshot!(
    settings,
    json!({
        "type": "settings", "commandId": "cmd-6", "threadId": "thr-1",
        "choice": {"agent": "claude", "model": "opus", "effort": "max", "fast": false}
    })
);

message_snapshot!(
    notice,
    json!({
        "type": "notice", "commandId": "cmd-7", "threadId": "thr-1", "turnId": "turn-3",
        "notices": [{"id": "note-2", "text": "A review finished."}]
    })
);

message_snapshot!(
    attachment_put,
    json!({
        "type": "attachment.put", "commandId": "cmd-8", "threadId": "thr-1", "attachmentId": "notes-1",
        "name": "notes.txt", "mediaType": "text/plain", "sizeBytes": 5,
        "partNumber": 1, "partCount": 1, "data": "aGVsbG8="
    })
);

message_snapshot!(
    files_read,
    json!({
        "type": "files.read", "commandId": "cmd-9", "rootId": "repo", "path": "src/main.rs",
        "maxBytes": 2048
    })
);

message_snapshot!(
    files_diff,
    json!({
        "type": "files.diff", "commandId": "cmd-10", "rootId": "repo", "path": "src/main.rs",
        "baseBranch": "main"
    })
);

message_snapshot!(
    report_refresh_tree,
    json!({
        "type": "report.refresh", "commandId": "cmd-11", "kind": "tree", "rootId": "repo"
    })
);

message_snapshot!(
    report_refresh_changes,
    json!({
        "type": "report.refresh", "commandId": "cmd-12", "kind": "changes", "rootId": "repo"
    })
);

message_snapshot!(
    report_refresh_ports,
    json!({
        "type": "report.refresh", "commandId": "cmd-13", "kind": "ports"
    })
);

message_snapshot!(
    report_refresh_skills,
    json!({
        "type": "report.refresh", "commandId": "cmd-14", "kind": "skills"
    })
);

message_snapshot!(
    stats_read,
    json!({"type": "stats.read", "commandId": "cmd-15"})
);

message_snapshot!(
    secret_grant,
    json!({
        "type": "secret.grant", "commandId": "cmd-16", "requestId": "req-4",
        "values": {"DEPLOY_TOKEN": "example-secret-value"}
    })
);

message_snapshot!(
    secret_deny,
    json!({
        "type": "secret.deny", "commandId": "cmd-17", "requestId": "req-4",
        "message": "The request was denied."
    })
);

message_snapshot!(
    tool_result,
    json!({
        "type": "tool.result", "commandId": "cmd-18", "callId": "call-1",
        "text": "No matching note was found.", "isError": true
    })
);

message_snapshot!(
    update_check,
    json!({"type": "update.check", "commandId": "cmd-19"})
);

message_snapshot!(
    skill_read,
    json!({
        "type": "skill.read", "commandId": "cmd-20", "agent": "codex",
        "name": "review", "maxBytes": 1048576
    })
);

message_snapshot!(
    extension_command,
    json!({
        "type": "ext.acme.title.set", "commandId": "cmd-21", "title": "Review notes",
        "context": {"source": ["workspace", 4]}
    })
);
