#!/usr/bin/env python3
"""Pinned version, local status JSON, and success or login failure frames."""

import json
import os
import pathlib
import sys


def check_machine_environment():
    assert os.environ["ANTHROPIC_API_KEY"] == "fixture-api-key"
    assert pathlib.Path(os.environ["CLAUDE_CONFIG_DIR"]).resolve() == pathlib.Path("reader-config").resolve()
    assert os.environ["GH_TOKEN"] == "fixture-git-token"
    assert os.environ["DISABLE_AUTOUPDATER"] == "1"
    assert os.environ["CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC"] == "1"
    assert "AGENT_RUNNER_X" not in os.environ
    assert "CLAUDECODE" not in os.environ


args = sys.argv[1:]
if args == ["--version"]:
    print("2.1.318 (Claude Code)")
    sys.exit(0)

if args and args[0] == "auth":
    with pathlib.Path("auth-calls").open("a") as calls:
        calls.write(" ".join(args) + "\n")
    assert args == ["auth", "status", "--json"]
    check_machine_environment()
    null = os.stat(os.devnull)
    assert os.path.samestat(os.fstat(0), null)
    assert os.path.samestat(os.fstat(2), null)
    status = pathlib.Path("login-status.json").read_text()
    print(status, flush=True)
    sys.exit(0 if json.loads(status)["loggedIn"] else 1)

if pathlib.Path("machine-turn").exists():
    check_machine_environment()
    assert args[args.index("--setting-sources") + 1] == "user,project,local"
    assert args[args.index("--permission-mode") + 1] == "bypassPermissions"
    assert "--allow-dangerously-skip-permissions" in args
    assert "--strict-mcp-config" in args
    mcp_file = pathlib.Path(args[args.index("--mcp-config") + 1])
    assert "agent-runner" in json.loads(mcp_file.read_text())["mcpServers"]
    assert not (mcp_file.parent / "profile").exists()
    reader_values = {
        "ANTHROPIC_CONFIG_DIR": "reader-profiles",
        "ANTHROPIC_PROFILE": "reader",
        "CLAUDE_CODE_PROMPT_CACHE_TTL": "reader-ttl",
    }
    for name, value in reader_values.items():
        assert os.environ[name] == value, name
    for name in ("GIT_AUTHOR_NAME", "GIT_COMMITTER_NAME"):
        assert os.environ[name] == "Fixture Author"
    for name in ("GIT_AUTHOR_EMAIL", "GIT_COMMITTER_EMAIL"):
        assert os.environ[name] == "fixture@example.test"


def send(kind, **fields):
    print(json.dumps({"type": kind, "session_id": "machine-fixture", **fields}), flush=True)


initialize = json.loads(sys.stdin.readline())
assert initialize["request"]["subtype"] == "initialize"
send("control_response", response={
    "subtype": "success", "request_id": initialize["request_id"], "response": {},
})
user = json.loads(sys.stdin.readline())
assert user["type"] == "user"
uid = user["uuid"]
send("system", subtype="init")
wait_for_release = pathlib.Path("closed-input").exists()
if wait_for_release:
    os.close(0)
elif pathlib.Path("closed-control-input").exists():
    request = json.loads(sys.stdin.readline())
    assert request["type"] == "control_request"
    assert request["request"]["subtype"] == "set_model"
    os.close(0)
    send("control_response", response={
        "subtype": "success", "request_id": request["request_id"], "response": {},
    })

login_error = pathlib.Path("login-error")
if login_error.exists():
    text = "Not logged in · Please run /login"
    send("assistant", error=login_error.read_text(), isApiErrorMessage=True, message={
        "id": "api-error", "model": "<synthetic>", "content": [{"type": "text", "text": text}],
    })
    if wait_for_release:
        release = pathlib.Path("release-result")
        while not release.exists():
            os.sched_yield()
    send("result", subtype="success", is_error=True, result=text, terminal_reason="api_error")
    sys.exit(1)

send("assistant", user_message_uuid=uid, message={
    "id": "reply-1", "content": [{"type": "text", "text": "Machine turn ready."}],
})
send("result", subtype="success", is_error=False, user_message_uuids=[uid])
sys.stdin.read()
