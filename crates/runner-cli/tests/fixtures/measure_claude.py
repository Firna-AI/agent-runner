#!/usr/bin/env python3
"""A local Claude stream-json fixture for first-start measurements."""

import json
import os
import sys

if sys.argv[1:] == ["--version"]:
    print("2.1.318 (Claude Code)")
    sys.exit(0)

assert os.environ["ANTHROPIC_BASE_URL"] == "https://api.anthropic.com"
assert "ANTHROPIC_PROFILE" not in os.environ
assert "--mcp-config" not in sys.argv
key = "CLAUDE_CODE_API_KEY_FILE_DESCRIPTOR"
token = "CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR"
descriptors = [os.environ[name] for name in (key, token) if name in os.environ]
assert len(descriptors) == 1
with os.fdopen(int(descriptors[0])) as pipe:
    login = pipe.read().strip()
assert login == ("fixture-key-value" if key in os.environ else "fixture-token-value")
assert all(login not in value for value in [*os.environ.values(), *sys.argv])

def send(kind, **fields):
    print(json.dumps({"type": kind, "session_id": "sample-session", **fields}), flush=True)

start = json.loads(sys.stdin.readline())
send("control_response", response={
    "request_id": start["request_id"], "subtype": "success", "response": {},
})
prompt = json.loads(sys.stdin.readline())
assert prompt["message"]["content"] == "Reply with only the word ready."
send("system", subtype="init")
send("assistant", message={"id": "sample", "content": [{"type": "text", "text": login}]})
send("stream_event", event={"type": "message_stop"})
send("result", subtype="success", user_message_uuid=prompt["uuid"])
sys.stdin.read()
