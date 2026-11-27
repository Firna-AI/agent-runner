//! Snapshots for turns, agent output, tool parts, and runner status.

use serde_json::json;

event_snapshot!(
    turn_started,
    json!({
        "type": "turn.started", "threadId": "thr-1", "turnId": "turn-3",
        "choice": {"agent": "claude", "model": "sonnet", "effort": "low", "fast": false},
        "messageIds": ["msg-1"], "startedAt": 1795788089000_i64
    })
);

event_snapshot!(
    turn_thinking,
    json!({
        "type": "turn.thinking", "threadId": "thr-1", "turnId": "turn-3"
    })
);

event_snapshot!(
    assistant_delta,
    json!({
        "type": "assistant.delta", "threadId": "thr-1", "turnId": "turn-3",
        "messageId": "reply-1", "text": "One change"
    })
);

event_snapshot!(
    assistant_completed,
    json!({
        "type": "assistant.completed", "threadId": "thr-1", "turnId": "turn-3",
        "messageId": "reply-1", "text": "One change is needed.", "userMessageIds": ["msg-1", "msg-3"]
    })
);

event_snapshot!(
    tool_updated,
    json!({
        "type": "tool.updated", "threadId": "thr-1", "turnId": "turn-3",
        "tool": {
            "id": "tool-1", "name": "Read", "kind": "read", "target": "notes.txt",
            "detail": "contents", "omittedDetailBytes": 0, "state": "done"
        }
    })
);

event_snapshot!(
    tool_detail_first_part,
    json!({
        "type": "tool.detail.part", "threadId": "thr-1", "turnId": "turn-3", "toolId": "tool-1",
        "partNumber": 1, "final": false, "detail": "Prefix",
        "tool": {
            "id": "tool-1", "name": "Read", "kind": "read", "target": "notes.txt",
            "detail": null, "omittedDetailBytes": 12, "state": "done"
        }
    })
);

event_snapshot!(
    tool_detail_final_part,
    json!({
        "type": "tool.detail.part", "threadId": "thr-1", "turnId": "turn-3", "toolId": "tool-1",
        "partNumber": 2, "final": true, "detail": " suffix"
    })
);

event_snapshot!(
    turn_completed,
    json!({
        "type": "turn.completed", "threadId": "thr-1", "turnId": "turn-3", "state": "finished",
        "durationMs": 2400, "omittedFileCount": 1, "userMessageIds": ["msg-1", "msg-3"],
        "endReason": "background_work_limit",
        "files": [{
            "rootId": "repo", "path": "src/new.rs", "previousPath": "src/old.rs",
            "change": "renamed", "added": 2, "removed": 1
        }]
    })
);

event_snapshot!(
    turn_completed_files_unavailable,
    json!({
        "type": "turn.completed", "threadId": "thr-1", "turnId": "turn-3", "state": "stopped",
        "durationMs": 750, "files": [], "omittedFileCount": 0,
        "userMessageIds": ["msg-1"], "filesUnavailable": true
    })
);

event_snapshot!(
    turn_failed,
    json!({
        "type": "turn.failed", "threadId": "thr-1", "turnId": "turn-3",
        "error": {"code": "agent_unavailable", "message": "The agent is unavailable."},
        "durationMs": 0, "userMessageIds": ["msg-1"]
    })
);

event_snapshot!(
    thread_started,
    json!({
        "type": "thread.started", "threadId": "thr-child", "parentThreadId": "thr-1",
        "parentTurnId": "turn-3", "agent": "claude", "description": "Check the appendix."
    })
);

event_snapshot!(
    notice_read,
    json!({
        "type": "notice.read", "threadId": "thr-1", "turnId": "turn-3",
        "noticeIds": ["note-1", "note-2"]
    })
);

event_snapshot!(
    secret_request,
    json!({
        "type": "secret.request", "requestId": "req-4", "threadId": "thr-1", "turnId": "turn-3",
        "names": ["DEPLOY_TOKEN"], "command": "./deploy.sh",
        "reason": "Deploy the preview.", "expiresAt": 1795788090000_i64
    })
);

event_snapshot!(
    tool_call,
    json!({
        "type": "tool.call", "callId": "call-1", "threadId": "thr-1", "turnId": "turn-3",
        "name": "lookup-note", "input": {"title": "Review notes", "include": ["drafts", "final"]}
    })
);

event_snapshot!(runner_ready, json!({"type": "runner.ready"}));

event_snapshot!(
    runner_warning,
    json!({
        "type": "runner.warning", "code": "turn_not_running", "message": "The turn is idle.",
        "threadId": "thr-1", "turnId": "turn-3", "commandId": "cmd-21"
    })
);

event_snapshot!(
    extension_event,
    json!({
        "type": "ext.acme.title.updated", "title": "Review notes", "revision": 4
    })
);
