#!/usr/bin/env python3
"""Run the machine fixture with the pin and build metadata as its version."""

import os
import pathlib
import sys

args = sys.argv[1:]
if args == ["--version"]:
    print("2.1.318+local (Claude Code)")
    sys.exit(0)

fixture = pathlib.Path(__file__).with_name("claude_machine.py")
os.execv(fixture, [str(fixture), *args])
