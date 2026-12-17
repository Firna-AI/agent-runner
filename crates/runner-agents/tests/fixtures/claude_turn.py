#!/usr/bin/env python3
"""A stream-json session using the pinned CLI's input and output shapes."""

import json
import os
import pathlib
import stat
import sys

if sys.argv[1:] == ["--version"]:
    print("2.1.318 (Claude Code)")
    sys.exit(0)

args = sys.argv[1:]


def option(flag):
    return args[args.index(flag) + 1] if flag in args else None


resume = option("--resume")
sources = option("--setting-sources")
pathlib.Path("launch-options").write_text(json.dumps([resume, sources]))
pathlib.Path("claude-config-dir").write_text(os.environ.get("CLAUDE_CONFIG_DIR", ""))
assert resume == "saved-claude-session"
assert sources == "project"

for key in ("--input-format", "--output-format"):
    assert args[args.index(key) + 1] == "stream-json"
assert args[args.index("--model") + 1] == "model-test"
assert args[args.index("--effort") + 1] == "max"
assert "--await-initialize" in args and "--include-partial-messages" in args
assert args[args.index("--permission-mode") + 1] == "bypassPermissions"
assert json.loads(args[args.index("--settings") + 1]) == {
    "fastMode": True,
    "ultracode": True,
}
mcp_file = pathlib.Path(args[args.index("--mcp-config") + 1])
servers = json.loads(mcp_file.read_text())["mcpServers"]
assert set(servers) == {"host", "turn-tool", "agent-runner"}
assert servers["host"]["type"] == "http"
assert servers["turn-tool"]["args"] == ["one"]
runner_server = servers["agent-runner"]
assert runner_server["type"] == "stdio"
assert runner_server["args"] == ["mcp"]
for variable in ("AGENT_RUNNER_SOCKET", "AGENT_RUNNER_KEY"):
    assert os.environ[variable] == runner_server["env"][variable]
for variable in ("GIT_AUTHOR_NAME", "GIT_COMMITTER_NAME"):
    assert os.environ[variable] == "Fixture Author"
for variable in ("GIT_AUTHOR_EMAIL", "GIT_COMMITTER_EMAIL"):
    assert os.environ[variable] == "fixture@example.test"
assert os.environ["FIXTURE_FLAG"] == "with spaces"
assert os.environ["CLAUDE_CODE_PROMPT_CACHE_TTL"] == "1h"
assert "OPENAI_API_KEY" not in os.environ
assert "ANTHROPIC_API_KEY" not in os.environ
assert "ANTHROPIC_BASE_URL" not in os.environ
assert "fixture-turn-token" not in os.environ.values()
assert "http://127.0.0.1:9/gateway" not in os.environ.values()
assert not any("fixture-turn-token" in arg or "/gateway" in arg for arg in args)
profile = pathlib.Path(os.environ["ANTHROPIC_CONFIG_DIR"])
name = os.environ["ANTHROPIC_PROFILE"] + ".json"
config = profile / "configs" / name
credentials = profile / "credentials" / name
for directory in (profile, config.parent, credentials.parent):
    assert stat.S_IMODE(directory.stat().st_mode) == 0o700
for file in (config, credentials):
    assert stat.S_IMODE(file.stat().st_mode) == 0o600
assert json.loads(config.read_text()) == {
    "base_url": "http://127.0.0.1:9/gateway",
    "authentication": {"type": "user_oauth"},
}
assert json.loads(credentials.read_text()) == {"access_token": "fixture-turn-token"}
pathlib.Path("profile-path").write_text(str(profile))

def send(kind, **fields):
    print(json.dumps({"type": kind, "session_id": "claude-session", **fields}), flush=True)

initialize = json.loads(sys.stdin.readline())
assert initialize["type"] == "control_request"
assert initialize["request"]["subtype"] == "initialize"
assert initialize["request"]["appendSystemPrompt"] == "Keep the project instructions."
send("control_response", response={
    "subtype": "success", "request_id": initialize["request_id"], "response": {},
})
user = json.loads(sys.stdin.readline())
assert user["type"] == "user" and user["message"]["role"] == "user"
prompt = user["message"]["content"]
assert prompt.startswith("Read this.\n")
assert prompt.endswith("The plan changed.")
uid = user["uuid"]
send("system", subtype="init")
send("user", uuid=uid, isReplay=True, message=user["message"])
for event in (
    {"type": "message_start", "message": {"id": "assistant-1"}},
    {"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}},
    {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "hello "}},
    {"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "world\udfff"}},
    {"type": "message_stop"},
):
    send("stream_event", event=event, user_message_uuid=uid)
send("assistant", user_message_uuid=uid, message={
    "id": "assistant-1", "content": [
        {"type": "text", "text": "hello world�"},
        {"type": "tool_use", "id": "tool-1", "name": "Read", "input": {"file_path": "note.txt"}},
    ],
})
send("user", message={"content": [{"type": "tool_result", "tool_use_id": "tool-1", "content": "content"}]})
send("result", is_error=False, subtype="success", user_message_uuids=[uid])
sys.stdin.read()
