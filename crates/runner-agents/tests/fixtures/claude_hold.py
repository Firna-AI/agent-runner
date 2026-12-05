#!/usr/bin/env python3
"""Hold an agent open and let the test observe its process and private files."""

import json
import os
from pathlib import Path
import signal
import socket
import sys

if sys.argv[1:] == ["--version"]:
    print("2.1.318 (Claude Code)")
    sys.exit(0)


def exit_on_release(_signal, _frame):
    control.sendall(b"T")
    assert control.recv(1) == b"X"
    sys.exit(0)


with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as control:
    on_term = exit_on_release if os.environ["FIXTURE_EXIT_ON_TERM"] == "true" else signal.SIG_IGN
    signal.signal(signal.SIGTERM, on_term)
    control.connect("fixture.sock")
    directory = str(Path(os.environ["ANTHROPIC_CONFIG_DIR"]).parent)
    ready = json.dumps({"pid": os.getpid(), "directory": directory})
    control.sendall(ready.encode() + b"\n")
    sys.stdin.read()
