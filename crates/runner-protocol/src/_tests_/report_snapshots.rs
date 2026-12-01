//! Snapshots for file, resource, and optional reports.

use serde_json::json;

event_snapshot!(
    files_snapshot_tree,
    json!({
        "type": "files.snapshot", "rootId": "repo", "report": "tree", "revision": 7,
        "partNumber": 1, "partCount": 1, "omittedEntryCount": 0,
        "entries": [
            {"path": "src", "name": "src", "kind": "directory", "change": null},
            {"path": "src/main.rs", "name": "main.rs", "kind": "file", "change": "modified"}
        ]
    })
);

event_snapshot!(
    files_snapshot_changes,
    json!({
        "type": "files.snapshot", "rootId": "repo", "report": "changes", "revision": 3,
        "refreshCommandId": "changes-refresh",
        "partNumber": 2, "partCount": 2, "baseBranch": "preview-main", "displayBaseBranch": "[redacted]",
        "files": [{
            "path": "src/new.rs", "previousPath": "src/old.rs", "change": "renamed",
            "added": 2, "removed": 1, "uncommitted": true
        }],
        "summary": {"files": 2, "added": 4, "removed": 1},
        "omitted": {"files": 1, "added": 3, "removed": 2},
        "unpushedCommits": 1, "uncommittedFileCount": 2
    })
);

event_snapshot!(
    files_changed,
    json!({
        "type": "files.changed", "rootId": "repo", "revision": 8, "omittedEntryCount": 1,
        "changes": [
            {"operation": "upsert", "entry": {
                "path": "src/new.rs", "name": "new.rs", "kind": "file", "change": "added"
            }},
            {"operation": "remove", "path": "src/deleted.rs"},
            {"operation": "move", "previousPath": "src/old.rs", "entry": {
                "path": "src/main.rs", "name": "main.rs", "kind": "file", "change": "renamed"
            }}
        ]
    })
);

event_snapshot!(
    files_unavailable,
    json!({"type": "files.unavailable", "rootId": "notes"})
);

event_snapshot!(
    stats_updated,
    json!({
        "type": "stats.updated", "sampledAt": 1795788090000_i64, "source": "cgroup",
        "cpu": {"usedCores": null, "limitCores": 2.5},
        "memory": {"usedBytes": 1234, "limitBytes": null},
        "disks": [{"rootId": "repo", "totalBytes": 8192, "availableBytes": 4096}]
    })
);

event_snapshot!(
    ports_updated,
    json!({
        "type": "ports.updated", "refreshCommandId": "ports-refresh", "ports": [
            {"port": 3000, "name": "preview", "folder": {"rootId": "repo", "path": ""}},
            {"port": 8080, "name": null, "folder": null}
        ]
    })
);

event_snapshot!(
    skills_updated,
    json!({
        "type": "skills.updated",
        "refreshCommandId": "skills-refresh",
        "claude": [{"name": "review", "description": "Review a change.", "manualOnly": true}],
        "codex": [{"name": "check", "description": ""}]
    })
);
