#!/usr/bin/env python3
"""Codex App Server v2 requests, replies, and notifications from stdio."""

import base64
import json
import os
import pathlib
import stat
import sys

if sys.argv[1:] == ["--version"]:
    print("codex-cli 0.170.0")
    sys.exit(0)

assert sys.argv[-1:] == ["app-server"]
home = pathlib.Path(os.environ["CODEX_HOME"])
assert stat.S_IMODE(home.stat().st_mode) == 0o700
assert home.joinpath("sessions").is_symlink()
assert home.joinpath("archived_sessions").is_symlink()
assert "OPENAI_API_KEY" not in os.environ
assert "fixture-turn-token" not in os.environ.values()
assert "http://127.0.0.1:9/gateway" not in os.environ.values()
config = home.joinpath("config.toml")
assert stat.S_IMODE(config.stat().st_mode) == 0o600
config_text = config.read_text()
assert "fixture-turn-token" not in config_text
auth = home.joinpath("auth.json")
token_login = auth.exists()
if token_login:
    assert stat.S_IMODE(auth.stat().st_mode) == 0o600
    login = json.loads(auth.read_text())
    assert login["auth_mode"] == "chatgpt"
    assert login["tokens"]["access_token"] == "fixture-turn-token"
    assert login["tokens"]["account_id"] == "public-account-id"
    claim_segment = login["tokens"]["id_token"].split(".")[1]
    claims = json.loads(base64.urlsafe_b64decode(claim_segment + "=" * (-len(claim_segment) % 4)))
    assert claims["email"] == "fixture@example.test"
    assert claims["https://api.openai.com/auth"]["chatgpt_account_id"] == "public-account-id"
    assert '"http://127.0.0.1:9/gateway/backend-api"' in config_text
    assert 'cli_auth_credentials_store = "file"' in config_text
else:
    assert '"http://127.0.0.1:9/gateway"' in config_text
    assert 'cli_auth_credentials_store = "ephemeral"' in config_text
pathlib.Path("codex-home-path").write_text(str(home))

def send(frame):
    print(json.dumps(frame), flush=True)

def request(method):
    frame = json.loads(sys.stdin.readline())
    assert frame["method"] == method, frame
    return frame

def respond(frame, **result):
    send({"id": frame["id"], "result": result})

def refuse(frame, message, data=None):
    send({"id": frame["id"], "error": {"code": -32600, "message": message, "data": data}})

def notify(method, **params):
    send({"method": method, "params": params})

def turn(method, thread_id, turn_id, status):
    notify(method, threadId=thread_id, turn={"id": turn_id, "status": status, "items": []})

def item(method, thread_id, turn_id, **item):
    notify(method, threadId=thread_id, turnId=turn_id, item=item,
           startedAtMs=1, completedAtMs=2)

def read_input(frame, thread, turn_id):
    client = frame["params"]["clientUserMessageId"]
    item("item/completed", thread, turn_id, type="userMessage", id=client, clientId=client,
         content=frame["params"]["input"])

initialize = request("initialize")
assert initialize["params"]["capabilities"]["experimentalApi"]
respond(initialize, userAgent="codex", codexHome=str(home), platformFamily="unix", platformOs="linux")
request("initialized")
notify("remoteControl/status/changed", status="disabled")
if token_login:
    respond(request("account/read"), account=None, requiresOpenaiAuth=True)
    respond(request("configRequirements/read"), requirements={"chatgptBaseUrl": "http://127.0.0.1:9/gateway/backend-api/"})
    read = request("thread/read")
    assert read["params"] == {"threadId": "old-thread", "includeTurns": False}
    respond(read, thread={"id": "old-thread", "modelProvider": "runner_gateway"})
    thread = request("thread/fork")
    assert thread["params"]["threadId"] == "old-thread"
    assert thread["params"]["modelProvider"] == "openai"
    thread_id = "forked-thread"
else:
    login = request("account/login/start")
    assert login["params"] == {"type": "apiKey", "apiKey": "fixture-turn-token"}
    respond(login, type="apiKey")
    saved_mode = pathlib.Path("codex-restore-mode")
    if saved_mode.exists():
        mode = saved_mode.read_text()
        read = request("thread/read")
        assert read["params"] == {"threadId": "old-thread", "includeTurns": False}
        provider = "openai" if mode == "refuse-fork" else "runner_gateway"
        respond(read, thread={"id": "old-thread", "modelProvider": provider})
        if mode != "refuse-fork":
            thread = request("thread/resume")
            assert thread["params"]["threadId"] == "old-thread"
            assert thread["params"]["modelProvider"] == "runner_gateway"
        if mode == "refuse-resume":
            refuse(thread, "The saved thread cannot be resumed")
            sys.stdin.read()
            sys.exit(0)
        if mode == "mismatch-fallback":
            refuse(thread, "Model provider mismatch", {"type": "modelProviderMismatch"})
        if mode in ("refuse-fork", "mismatch-fallback"):
            thread = request("thread/fork")
            assert thread["params"]["threadId"] == "old-thread"
        if mode == "refuse-fork":
            assert thread["params"]["modelProvider"] == "runner_gateway"
            refuse(thread, "The saved thread cannot be forked")
            sys.stdin.read()
            sys.exit(0)
        thread_id = "old-thread" if mode == "resume" else "fallback-fork"
    else:
        thread = request("thread/start")
        thread_id = "root-thread"
    assert thread["params"]["modelProvider"] == "runner_gateway"
assert thread["params"]["developerInstructions"] == "Keep the project instructions."
assert thread["params"]["approvalPolicy"] == "never"
assert thread["params"]["sandbox"] == "danger-full-access"
respond(thread, thread={"id": thread_id, "modelProvider": thread["params"]["modelProvider"]})
first = request("turn/start")
mode = first["params"]["model"]
assert mode in ("model-test", "late-steer", "error-before-end", "mcp-registration", "git-credentials", "file-inputs",
                "input-ownership", "saved-conversation", "child-burst", "idle-notes", "idle-note-steer")
assert first["params"]["threadId"] == thread_id
assert first["params"]["effort"] == "ultra"
assert first["params"]["serviceTierForTurn"] == "priority"
if mode != "idle-notes":
    respond(first, turn={"id": "turn-one", "status": "inProgress", "items": []})
turn("turn/started", thread_id, "turn-one", "inProgress")
read_input(first, thread_id, "turn-one")
if mode in ("mcp-registration", "git-credentials"):
    if mode == "mcp-registration":
        assert os.environ["FIXTURE_FLAG"] == "with spaces"
    pathlib.Path("codex-launch-options.json").write_text(json.dumps(sys.argv[1:-1]))
    pathlib.Path("runner-mcp-env.json").write_text(json.dumps({
        key: os.environ[key] for key in ("AGENT_RUNNER_SOCKET", "AGENT_RUNNER_KEY") if key in os.environ
    }))
    if mode == "git-credentials":
        pathlib.Path("git-config-env.json").write_text(json.dumps({
            name: value for name, value in os.environ.items() if name.startswith("GIT_CONFIG_")
        }))
    turn("turn/completed", thread_id, "turn-one", "completed")
elif mode == "file-inputs":
    notify("item/agentMessage/delta", threadId=thread_id, turnId="turn-one", itemId="answer", delta="Reading.")
    steer = request("turn/steer")
    assert steer["params"]["expectedTurnId"] == "turn-one"
    pathlib.Path("codex-file-inputs.json").write_text(json.dumps([
        frame["params"]["input"] for frame in (first, steer)
    ]))
    respond(steer, turnId="turn-one")
    read_input(steer, thread_id, "turn-one")
    turn("turn/completed", thread_id, "turn-one", "completed")
elif token_login:
    turn("turn/completed", thread_id, "turn-one", "completed")
elif mode == "saved-conversation":
    item("item/completed", thread_id, "turn-one", type="agentMessage", id="saved-answer", text="Continued conversation")
    turn("turn/completed", thread_id, "turn-one", "completed")
elif mode in ("idle-notes", "idle-note-steer"):
    item("item/completed", thread_id, "turn-one", type="agentMessage", id="initial-reply", text="Initial reply.")
    if mode == "idle-note-steer":
        note = request("turn/steer")
        assert [part["text"] for part in note["params"]["input"]] == ["App note: First"]
        turn("turn/completed", thread_id, "turn-one", "completed")
        refuse(note, "no active turn to steer")
    else:
        turn("turn/completed", thread_id, "turn-one", "completed")
        respond(first, turn={"id": "turn-one", "status": "completed", "items": []})
    line = sys.stdin.readline()
    if line:
        next_input = json.loads(line)
        assert next_input["method"] == "turn/start"
        assert [part["text"] for part in next_input["params"]["input"]] == [
            "Next user message.", "App note: First", "App note: Second", "App note: With message",
        ]
        respond(next_input, turn={"id": "next-turn", "status": "inProgress", "items": []})
        read_input(next_input, thread_id, "next-turn")
        item("item/completed", thread_id, "next-turn", type="agentMessage", id="next-reply", text="Next reply.")
        turn("turn/completed", thread_id, "next-turn", "completed")
elif mode == "child-burst":
    turn("turn/started", "first-child", "first-turn", "inProgress")
    item("item/completed", "first-child", "first-turn", type="agentMessage", id="first-answer", text="First answer")
    turn("turn/completed", "first-child", "first-turn", "completed")
    turn("turn/started", "second-child", "second-turn", "inProgress")
    for index in range(260):
        notify("item/agentMessage/delta", threadId="second-child", turnId="second-turn",
               itemId="second-answer", delta=str(index))
    item("item/completed", "second-child", "second-turn", type="agentMessage", id="second-answer", text="Second answer")
    turn("turn/completed", "second-child", "second-turn", "completed")
    for child, description in (("first-child", "First child"), ("second-child", "Second child")):
        item("item/completed", thread_id, "turn-one", type="collabAgentToolCall", id=f"spawn-{child}",
             tool="spawnAgent", senderThreadId=thread_id, receiverThreadIds=[child],
             status="completed", prompt=description)
    turn("turn/completed", thread_id, "turn-one", "completed")
elif mode == "input-ownership":
    notify("item/agentMessage/delta", threadId=thread_id, turnId="turn-one", itemId="answer", delta="Working")
    for text in ("Consumed.", "Waiting one.", "App note: Waiting two."):
        steer = request("turn/steer")
        assert steer["params"]["input"][0]["text"] == text
        respond(steer, turnId="turn-one")
        if text == "Consumed.":
            read_input(steer, thread_id, "turn-one")
    line = sys.stdin.readline()
    if line:
        interrupt = json.loads(line)
        assert interrupt["method"] == "turn/interrupt"
        assert interrupt["params"] == {"threadId": thread_id, "turnId": "turn-one"}
        respond(interrupt)
        turn("turn/completed", thread_id, "turn-one", "interrupted")
else:
    notify("item/agentMessage/delta", threadId=thread_id, turnId="turn-one", itemId="main-answer", delta="Hi")
    steer = request("turn/steer")
    assert steer["params"]["threadId"] == thread_id and steer["params"]["expectedTurnId"] == "turn-one"
    assert steer["params"]["input"][0]["text"] == ("One more. /review" if mode == "late-steer" else "One more.")
    if mode in ("late-steer", "error-before-end"):
        rejection = {"id": steer["id"], "error": {"code": -32600, "message": "no active turn to steer"}}
        if mode == "error-before-end":
            send(rejection)
            item("item/completed", thread_id, "turn-one", type="agentMessage", id="final-first", text="First answer")
        turn("turn/completed", thread_id, "turn-one", "completed")
        if mode == "late-steer":
            send(rejection)
        later = request("turn/start")
        if mode == "late-steer":
            assert steer["params"]["input"][1]["type"] == "skill"
            assert later["params"]["input"] == steer["params"]["input"][:-1]
            assert later["params"]["clientUserMessageId"] == steer["params"]["clientUserMessageId"]
        else:
            assert later["params"]["input"] == steer["params"]["input"]
        respond(later, turn={"id": "next-reply", "status": "inProgress", "items": []})
        read_input(later, thread_id, "next-reply")
        item("item/completed", thread_id, "next-reply", type="agentMessage", id="later-answer", text="Retried input")
        turn("turn/completed", thread_id, "next-reply", "completed")
        sys.stdin.read()
        sys.exit(0)
    respond(steer, turnId="turn-one")
    read_input(steer, thread_id, "turn-one")
    notify("thread/started", thread={"id": "subagent", "modelProvider": "runner_gateway", "model": "model-child"})
    turn("turn/started", "subagent", "sub-turn", "inProgress")
    turn("turn/started", "nested", "nested-turn", "inProgress")
    item("item/completed", "nested", "nested-turn", type="agentMessage", id="nested-answer", text="Nested answer")
    turn("turn/completed", "nested", "nested-turn", "completed")
    item("item/completed", "subagent", "sub-turn", type="collabAgentToolCall", id="nested-spawn",
         tool="spawnAgent", senderThreadId="subagent", receiverThreadIds=["nested"],
         status="completed", prompt="Check dependencies")
    item("item/completed", "subagent", "sub-turn", type="agentMessage", id="sub-answer", text="Child says hi")
    turn("turn/completed", "subagent", "sub-turn", "completed")
    item("item/completed", thread_id, "turn-one", type="collabAgentToolCall", id="spawn",
         tool="spawnAgent", senderThreadId=thread_id, receiverThreadIds=["subagent"],
         status="completed", model="model-child", prompt="Inspect code")
    item("item/completed", thread_id, "turn-one", type="agentMessage", id="main-answer", text="Hi there")
    interrupt = request("turn/interrupt")
    assert interrupt["params"] == {"threadId": thread_id, "turnId": "turn-one"}
    respond(interrupt)
    turn("turn/completed", thread_id, "turn-one", "interrupted")
    later = request("turn/start")
    assert later["params"]["model"] == "changed"
    assert later["params"]["serviceTierForTurn"] == "default"
    respond(later, turn={"id": "next-reply", "status": "inProgress", "items": []})
    read_input(later, thread_id, "next-reply")
    item("item/completed", thread_id, "next-reply", type="agentMessage", id="later-answer", text="Updated choice")
    turn("turn/completed", thread_id, "next-reply", "completed")
sys.stdin.read()
