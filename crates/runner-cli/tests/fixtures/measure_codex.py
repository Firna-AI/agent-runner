#!/usr/bin/env python3
"""A local Codex App Server fixture for first-start measurements."""

import json
import os
import pathlib
import sys

if sys.argv[1:] == ["--version"]:
    print("codex-cli 0.170.0")
    sys.exit(0)

login = "fixture-codex-key"
assert all(login not in value for value in [*os.environ.values(), *sys.argv])
assert sys.argv[-1] == "app-server"
home = pathlib.Path(os.environ["CODEX_HOME"])
config = home.joinpath("config.toml").read_text()
assert 'base_url = "https://api.openai.com/v1"' in config
assert 'cli_auth_credentials_store = "ephemeral"' in config
assert "mcp_servers.agent-runner" not in config and login not in config
assert not home.joinpath("auth.json").exists()

def request(method):
    frame = json.loads(sys.stdin.readline())
    assert frame["method"] == method
    return frame

def reply(frame, **result):
    print(json.dumps({"id": frame["id"], "result": result}), flush=True)

def event(method, **params):
    print(json.dumps({"method": method, "params": params}), flush=True)

reply(request("initialize"))
request("initialized")
key = request("account/login/start")
assert key["params"] == {"type": "apiKey", "apiKey": login}
reply(key, type="apiKey")
thread = request("thread/start")
assert thread["params"]["developerInstructions"] is None
reply(thread, thread={"id": "measurement"})
turn = request("turn/start")
assert turn["params"]["input"][0]["text"] == "Reply with only the word ready."
reply(turn, turn={"id": "first", "status": "inProgress"})
event("turn/started", threadId="measurement", turn={"id": "first", "status": "inProgress"})
event("item/agentMessage/delta", threadId="measurement", turnId="first", itemId="answer", delta="ready")
event("turn/completed", threadId="measurement", turn={"id": "first", "status": "completed"})
sys.stdin.read()
