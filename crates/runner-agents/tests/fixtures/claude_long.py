#!/usr/bin/env python3
"""Steering, task notifications, Stop hooks and drop results from stream-json."""

import json
import os
import pathlib
import sys

if sys.argv[1:] == ["--version"]:
    print("2.1.318 (Claude Code)")
    sys.exit(0)

def receive():
    return json.loads(sys.stdin.readline())

def send(kind, **fields):
    print(json.dumps({"type": kind, "session_id": "long-session", **fields}), flush=True)

def succeed(frame, **response):
    send("control_response", response={
        "request_id": frame["request_id"], "subtype": "success", "response": response,
    })

def reply(message_id, text, **fields):
    send("assistant", message={"id": message_id, "content": [{"type": "text", "text": text}]}, **fields)
    send("stream_event", event={"type": "message_stop"}, **{
        key: value for key, value in fields.items() if key in ("parent_tool_use_id", "agent_id")
    })

def stop_hook(request, tasks, crons):
    send("control_request", request_id=request, request={
        "subtype": "hook_callback",
        "callback_id": hook_id,
        "input": {"hook_event_name": "Stop", "background_tasks": tasks, "session_crons": crons},
    })
    response = receive()["response"]
    assert response["request_id"] == request and response["subtype"] == "success"
    return response["response"]

initialize = receive()
succeed(initialize)
first = receive()
mode = sys.argv[sys.argv.index("--model") + 1]
if mode == "startup-error":
    send("result", subtype="error_during_execution", is_error=True, errors=["The program cannot start."])
    sys.stdin.read()
    sys.exit(0)

send("system", subtype="init")
if mode in ("mcp-registration", "git-credentials"):
    if mode == "mcp-registration":
        assert os.environ["FIXTURE_FLAG"] == "with spaces"
    config = sys.argv[sys.argv.index("--mcp-config") + 1]
    pathlib.Path("mcp-config-path").write_text(config)
    pathlib.Path("runner-mcp-env.json").write_text(json.dumps({
        key: os.environ[key] for key in ("AGENT_RUNNER_SOCKET", "AGENT_RUNNER_KEY") if key in os.environ
    }))
    if mode == "git-credentials":
        pathlib.Path("git-config-env.json").write_text(json.dumps({
            name: value for name, value in os.environ.items() if name.startswith("GIT_CONFIG_")
        }))
    send("result", subtype="success", user_message_uuid=first["uuid"])
    sys.stdin.read()
elif mode == "file-inputs":
    send("system", subtype="thinking_tokens")
    second = receive()
    pathlib.Path("claude-file-inputs.json").write_text(json.dumps({
        "prompts": [frame["message"]["content"] for frame in (first, second)],
        "skill_directory": sys.argv[sys.argv.index("--add-dir") + 1] if "--add-dir" in sys.argv else None,
    }))
    send("result", subtype="success", user_message_uuids=[first["uuid"], second["uuid"]])
    sys.stdin.read()
elif mode == "idle-notes":
    reply("initial-reply", "Initial reply.", user_message_uuid=first["uuid"])
    send("result", subtype="success", user_message_uuid=first["uuid"])
    line = sys.stdin.readline()
    if line:
        next_input = json.loads(line)
        assert next_input["message"]["content"].splitlines() == [
            "Next user message.", "App note: First", "App note: Second", "App note: With message",
        ]
        reply("next-reply", "Next reply.", user_message_uuid=next_input["uuid"])
        send("result", subtype="success", user_message_uuid=next_input["uuid"])
        sys.stdin.read()
elif mode == "drop":
    send("result", subtype="error_during_execution", is_error=True,
         errors=["The connection dropped mid-response. The response above may be incomplete."],
         user_message_uuid=first["uuid"])
    continued = receive()
    assert continued["uuid"] != first["uuid"]
    assert "Continue from where you stopped" in continued["message"]["content"]
    pathlib.Path("continuation-seen").touch()
    send("result", subtype="error_during_execution", is_error=True,
         user_message_uuid=continued["uuid"],
         errors=["The connection dropped mid-response. The response above may be incomplete."])
elif mode == "interrupt-during-tool":
    reply("before-tool", "Text before the tool.", user_message_uuid=first["uuid"])
    send("assistant", message={"id": "tool-message", "content": [{
        "type": "tool_use", "id": "running-tool", "name": "Read", "input": {"file_path": "fixture.txt"},
    }]})
    interrupt = receive()
    assert interrupt["request"]["subtype"] == "interrupt"
    succeed(interrupt, still_queued=[])
    sys.stdin.read()
elif mode == "prewait-interrupt":
    interrupt = receive()
    assert interrupt["request"]["subtype"] == "interrupt"
    succeed(interrupt, still_queued=[first["uuid"]])
    send("result", subtype="error_during_execution", is_error=True,
         errors=["Request interrupted by user"], user_message_uuid=first["uuid"])
    waiting = receive()
    assert waiting["message"]["content"] == "After interrupt."
    reply("after-interrupt", "The waiting input ran.", user_message_uuid=waiting["uuid"])
    send("result", subtype="success", user_message_uuid=waiting["uuid"])
    sys.stdin.read()
elif mode == "queued-interrupt":
    send("system", subtype="thinking_tokens")
    waiting = [receive(), receive()]
    assert [item["message"]["content"] for item in waiting] == ["waiting-one", "waiting-two"]
    interrupt = receive()
    assert interrupt["request"]["subtype"] == "interrupt"
    succeed(interrupt, still_queued=[item["uuid"] for item in waiting] + ["provider-command"])
    send("result", subtype="error_during_execution", is_error=True,
         errors=["Request interrupted by user"], user_message_uuid=first["uuid"])
    reply("waiting-reply", "Answered waiting input", user_message_uuid=waiting[0]["uuid"])
    send("result", subtype="success", user_message_uuid=waiting[0]["uuid"])
    send("assistant", message={"id": "tool-reply", "content": [{
        "type": "tool_use", "id": "read-file", "name": "Read", "input": {"file_path": "fixture.txt"},
    }]}, user_message_uuid=waiting[1]["uuid"])
    send("user", message={"content": [{"type": "tool_result", "tool_use_id": "read-file"}]})
    send("result", subtype="success", result="", user_message_uuid=waiting[1]["uuid"])
    sys.stdin.read()
else:
    hook_id = initialize["request"]["hooks"]["Stop"][0]["hookCallbackIds"][0]
    assert initialize["request"]["forwardSubagentText"]
    send("system", subtype="thinking_tokens")
    for method, args in (
        ("set_model", {"model": "changed"}),
        ("apply_flag_settings", {"settings": {"effortLevel": None, "fastMode": False, "ultracode": False}}),
        ("set_max_thinking_tokens", {"max_thinking_tokens": 0}),
    ):
        frame = receive()
        assert frame["request"] == {"subtype": method, **args}
        succeed(frame)
    second = receive()
    assert second["message"]["content"] == "Next input."
    send("system", subtype="task_started", task_id="child", run_id="child-run", tool_use_id="agent-call",
         task_type="local_agent", description="Inspect files")
    reply("child-reply", "Child reply", parent_tool_use_id="agent-call", agent_id="child")
    send("system", subtype="task_notification", task_id="child", run_id="child-run", status="completed")
    reply("main-reply", "Combined reply", user_message_uuid=first["uuid"])
    send("system", subtype="background_tasks_changed", tasks=[{"task_id": "job", "description": "Build"}])
    tasks = [{"id": "job", "description": "Build", "status": "running"}]
    crons = [{"id": "wake", "schedule": "in one minute", "prompt": "Review files"}]
    note = stop_hook("hook-1", tasks, crons)["hookSpecificOutput"]["additionalContext"]
    assert "Build" in note and "Review files" in note and "30 days" in note
    assert stop_hook("hook-2", tasks, crons) == {}
    send("result", subtype="success", is_error=False, user_message_uuids=[first["uuid"], second["uuid"]])
    send("system", subtype="session_state_changed", state="idle")
    send("system", subtype="background_tasks_changed", tasks=[])
    send("system", subtype="session_state_changed", state="running")
    reply("wake-reply", "Wake-up reply")
    assert stop_hook("hook-3", [], []) == {}
    send("result", subtype="success", is_error=False, origin={"kind": "task-notification"})
    send("system", subtype="session_state_changed", state="idle")
    interrupt = receive()
    assert interrupt["request"]["subtype"] == "interrupt"
    succeed(interrupt)
    sys.stdin.read()
