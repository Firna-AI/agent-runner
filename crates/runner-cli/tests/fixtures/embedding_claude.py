#!/usr/bin/env python3
"""Record the helper configuration and complete one Claude turn."""

import json
import os
from pathlib import Path
import socket
import subprocess
import sys

if sys.argv[1:] == ["--version"]:
    print("2.1.318 (Claude Code)")
    sys.exit(0)


def send(kind, **fields):
    print(json.dumps({"type": kind, "session_id": "fixture-session", **fields}), flush=True)


initialize = json.loads(sys.stdin.readline())
send("control_response", response={
    "request_id": initialize["request_id"], "subtype": "success", "response": {},
})
prompt = json.loads(sys.stdin.readline())
send("system", subtype="init")

if Path("held-turn.sock").is_socket():
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as witness:
        witness.connect("held-turn.sock")
        sys.stdin.read()
    sys.exit(0)

config = Path(sys.argv[sys.argv.index("--mcp-config") + 1])
server = json.loads(config.read_text())["mcpServers"]["agent-runner"]
git = [
    [os.environ[f"GIT_CONFIG_KEY_{index}"], os.environ[f"GIT_CONFIG_VALUE_{index}"]]
    for index in range(int(os.environ["GIT_CONFIG_COUNT"]))
]
Path("helper-commands.json").write_text(json.dumps({
    "mcp_command": server["command"], "mcp_args": server["args"], "git": git,
}))
if os.environ.get("FIXTURE_GIT_CREDENTIAL_FILL") == "true":
    credential = subprocess.run(
        ["git", "credential", "fill"],
        input=b"protocol=https\nhost=github.com\n\n",
        env={
            **os.environ,
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_CONFIG_GLOBAL": "/dev/null",
            "GIT_TERMINAL_PROMPT": "0",
        },
        stdout=subprocess.PIPE,
        timeout=10,
        check=False,
    )
    Path("git-credential.txt").write_bytes(credential.stdout)
send("result", subtype="success", user_message_uuid=prompt["uuid"])
sys.stdin.read()
