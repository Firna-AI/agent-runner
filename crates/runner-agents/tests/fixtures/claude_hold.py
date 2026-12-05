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


def hold_descendant():
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as witness:
        witness.connect("descendant.sock")
        # The test keeps this connection open through its exit assertion.
        assert witness.recv(1) == b""


exit_on_term = os.environ["FIXTURE_EXIT_ON_TERM"] == "true"
if exit_on_term:
    signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGTERM})
else:
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    if os.fork() == 0:
        hold_descendant()
        sys.exit(0)


with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as control:
    control.connect("fixture.sock")
    directory = str(Path(os.environ["ANTHROPIC_CONFIG_DIR"]).parent)
    ready = json.dumps({"pid": os.getpid(), "directory": directory})
    control.sendall(ready.encode() + b"\n")
    if exit_on_term:
        signal.sigwait({signal.SIGTERM})
        control.sendall(b"T")
        assert control.recv(1) == b"X"
    else:
        while True:
            signal.pause()
