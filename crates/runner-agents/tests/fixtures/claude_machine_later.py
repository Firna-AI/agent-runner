#!/usr/bin/env python3
"""Run the machine fixture with a version that must stay above the pin."""

import os
import pathlib
import sys

args = sys.argv[1:]
if args == ["--version"]:
    print("2.5.0 (Claude Code)")
    sys.exit(0)

fixture = pathlib.Path(__file__).with_name("claude_machine.py")
os.execv(fixture, [str(fixture), *args])
