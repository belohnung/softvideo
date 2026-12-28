#!/usr/bin/env python3
"""Stabilize OpenH264 link order across filesystems without editing vendored code."""

import os
import sys
from pathlib import Path

args = sys.argv[1:]
if (
    len(args) > 2
    and args[0] in ("cqD", "cq")
    and Path(args[1]).match("libopenh264_*.a")
):
    args[2:] = sorted(args[2:])
os.execvp("ar", ["ar", *args])
