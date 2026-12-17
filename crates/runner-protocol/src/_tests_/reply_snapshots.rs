//! Snapshots for successful and failed direct replies.

use serde_json::json;

message_snapshot!(
    login_check_result,
    json!({
        "type": "login.check.result", "commandId": "c-1",
        "machineLogin": {"loggedIn": true, "authMethod": "api_key", "apiProvider": "firstParty"}
    })
);

message_snapshot!(
    login_check_result_unavailable,
    json!({"type": "login.check.result", "commandId": "c-2"})
);

message_snapshot!(
    files_read_success,
    json!({
        "type": "files.read.result", "commandId": "cmd-9",
        "result": {"ok": true, "file": {
            "path": "notes.txt", "mediaType": "text/plain", "sizeBytes": 5,
            "encoding": "utf-8", "content": "hello"
        }}
    })
);

message_snapshot!(
    files_read_failure,
    json!({
        "type": "files.read.result", "commandId": "cmd-9",
        "result": {"ok": false, "error": {
            "code": "file_too_large", "message": "The file exceeds the byte limit.",
            "sizeBytes": 2050, "limitBytes": 2048
        }}
    })
);

message_snapshot!(
    files_diff_success,
    json!({
        "type": "files.diff.result", "commandId": "cmd-10",
        "result": {"ok": true, "diff": {
            "path": "src/main.rs", "baseBranch": null, "oldContent": null, "newContent": "hello\n",
            "patch": "@@ -0,0 +1 @@\n+hello\n", "binary": false
        }}
    })
);

message_snapshot!(
    files_diff_failure,
    json!({
        "type": "files.diff.result", "commandId": "cmd-10",
        "result": {"ok": false, "error": {
            "code": "file_unavailable", "message": "The root is not a Git work tree."
        }}
    })
);

message_snapshot!(
    skill_read_success,
    json!({
        "type": "skill.read.result", "commandId": "cmd-20", "ok": true, "text": "# Review\n"
    })
);

message_snapshot!(
    skill_read_failure,
    json!({
        "type": "skill.read.result", "commandId": "cmd-20", "ok": false,
        "error": {"code": "skill_not_found", "message": "The skill is no longer available."}
    })
);
