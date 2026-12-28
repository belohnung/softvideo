#!/usr/bin/env python3
"""Select an H.264 encoder for Softvideo. The default uses the system package."""

import argparse
import bz2
import hashlib
import os
import platform
import sys
from enum import Enum, auto
from http.client import HTTPException
from pathlib import Path
from tempfile import TemporaryDirectory
from urllib.request import urlopen

CREDIT = "OpenH264 Video Codec provided by Cisco Systems, Inc."
MODULE = "libopenh264-2.7.0-linux64.8.so"
URL = f"https://ciscobinary.openh264.org/{MODULE}.bz2"
# Cisco's <module>.signed.sha256.txt covers the decompressed library
SHA256 = "1522f873a482923c5ec018a4415e1866898197528828c50f90fd300c94620df3"


class State(Enum):
    SYSTEM = "system"
    CISCO = "cisco"
    DISABLED = "disabled"


class Effect(Enum):
    INSTALL_CISCO = auto()
    WRITE_SELECTION = auto()


def step(state: State, request: State) -> tuple[Effect, ...]:
    if request == State.CISCO:
        return (Effect.INSTALL_CISCO, Effect.WRITE_SELECTION)
    if request == state:
        return ()
    return (Effect.WRITE_SELECTION,)


def directory() -> Path:
    data = Path(os.environ.get("XDG_DATA_HOME", ""))
    if not data.is_absolute():
        data = Path(os.environ.get("HOME", "")) / ".local/share"
    if not data.is_absolute():
        raise ValueError("Set XDG_DATA_HOME or HOME to an absolute path.")
    return data / "softvideo/openh264"


def selection(root: Path) -> State:
    try:
        choice = (root / "state").read_bytes()
    except FileNotFoundError:
        return State.SYSTEM
    match choice:
        case b"system\n":
            return State.SYSTEM
        case b"cisco\n":
            return State.CISCO
        case _:
            return State.DISABLED


def verified(module: Path) -> bool:
    return (
        module.is_file() and hashlib.sha256(module.read_bytes()).hexdigest() == SHA256
    )


def publish(path: Path, data: bytes) -> None:
    with TemporaryDirectory(dir=path.parent) as tmp:
        staged = Path(tmp) / path.name
        staged.write_bytes(data)
        staged.replace(path)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, epilog=CREDIT)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser(
        "status", help="show the selection and check the Cisco download"
    )
    commands.add_parser("disable", help="turn off encoding and keep any download")
    commands.add_parser("license", help="show Cisco's complete binary terms")
    enable = commands.add_parser(
        "enable", help="select system OpenH264 or Cisco's download", epilog=CREDIT
    )
    enable.add_argument(
        "provider",
        choices=["system", "cisco"],
        help="cisco downloads from Cisco if needed",
    )
    args = parser.parse_args()
    if args.command == "license":
        print(CISCO_LICENSE, end="")
        return
    print(CREDIT, flush=True)
    root = directory()
    module = root / MODULE
    state = selection(root)
    if args.command == "status":
        print(f"Encoder selection: {state.value} ({root})")
        if state == State.SYSTEM:
            print("Requires system libopenh264.so.8 (2.6 or 2.7).")
        if state == State.CISCO and not verified(module):
            raise ValueError(
                "Missing or damaged module; run 'enable cisco' to repair it."
            )
        return
    request = State(args.provider) if args.command == "enable" else State.DISABLED
    for effect in step(state, request):
        root.mkdir(mode=0o700, parents=True, exist_ok=True)
        match effect:
            case Effect.INSTALL_CISCO:
                if sys.platform != "linux" or platform.machine() != "x86_64":
                    raise ValueError("The Cisco download requires Linux x86-64.")
                print(f"Cisco binary terms: {sys.argv[0]} license")
                if not verified(module):
                    print(f"Downloading {URL}", flush=True)
                    with urlopen(URL) as response:
                        if response.geturl() != URL:
                            raise ValueError("Expected a direct download from Cisco.")
                        library = bz2.decompress(response.read())
                    if hashlib.sha256(library).hexdigest() != SHA256:
                        raise ValueError(
                            "OpenH264 SHA-256 mismatch; discarding the download."
                        )
                    publish(module, library)
                publish(root / "OPENH264_LICENSE.txt", CISCO_LICENSE.encode())
            case Effect.WRITE_SELECTION:
                publish(root / "state", f"{request.value}\n".encode())
    print(f"Encoder selection: {request.value} ({root})")
    print("Restart applications using Softvideo to apply the change.")


# Cisco BINARY_LICENSE.txt; escape trailing spaces to preserve the original bytes
CISCO_LICENSE = """\
-------------------------------------------------------
About The Cisco-Provided Binary of OpenH264 Video Codec
-------------------------------------------------------

Cisco provides this program under the terms of the BSD license.\x20\x20

Additionally, this binary is licensed under Cisco’s AVC/H.264 Patent Portfolio License from MPEG LA, at no cost to you, provided that the requirements and conditions shown below in the AVC/H.264 Patent Portfolio sections are met.\x20\x20

As with all AVC/H.264 codecs, you may also obtain your own patent license from MPEG LA or from the individual patent owners, or proceed at your own risk.  Your rights from Cisco under the BSD license are not affected by this choice.\x20\x20

For more information on the OpenH264 binary licensing, please see the OpenH264 FAQ found at http://www.openh264.org/faq.html#binary\x20

A corresponding source code to this binary program is available under the same BSD terms, which can be found at http://www.openh264.org

-----------
BSD License
-----------

Copyright © 2014 Cisco Systems, Inc.

All rights reserved.

Redistribution and use in source and binary forms, with or without modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the following disclaimer in the documentation and/or other materials provided with the distribution.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS “AS IS” AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED.  IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

-----------------------------------------
AVC/H.264 Patent Portfolio License Notice
-----------------------------------------

The binary form of this Software is distributed by Cisco under the AVC/H.264 Patent Portfolio License from MPEG LA, and is subject to the following requirements, which may or may not be applicable to your use of this software:\x20

THIS PRODUCT IS LICENSED UNDER THE AVC PATENT PORTFOLIO LICENSE FOR THE PERSONAL USE OF A CONSUMER OR OTHER USES IN WHICH IT DOES NOT RECEIVE REMUNERATION TO (i) ENCODE VIDEO IN COMPLIANCE WITH THE AVC STANDARD (“AVC VIDEO”) AND/OR (ii) DECODE AVC VIDEO THAT WAS ENCODED BY A CONSUMER ENGAGED IN A PERSONAL ACTIVITY AND/OR WAS OBTAINED FROM A VIDEO PROVIDER LICENSED TO PROVIDE AVC VIDEO.  NO LICENSE IS GRANTED OR SHALL BE IMPLIED FOR ANY OTHER USE.  ADDITIONAL INFORMATION MAY BE OBTAINED FROM MPEG LA, L.L.C. SEE HTTP://WWW.MPEGLA.COM

Accordingly, please be advised that content providers and broadcasters using AVC/H.264 in their service may be required to obtain a separate use license from MPEG LA, referred to as "(b) sublicenses" in the SUMMARY OF AVC/H.264 LICENSE TERMS from MPEG LA found at http://www.openh264.org/mpegla

---------------------------------------------
AVC/H.264 Patent Portfolio License Conditions
---------------------------------------------

In addition, the Cisco-provided binary of this Software is licensed under Cisco's license from MPEG LA only if the following conditions are met:

1. The Cisco-provided binary is separately downloaded to an end user’s device, and not integrated into or combined with third party software prior to being downloaded to the end user’s device;

2. The end user must have the ability to control (e.g., to enable, disable, or re-enable) the use of the Cisco-provided binary;

3. Third party software, in the location where end users can control the use of the Cisco-provided binary, must display the following text:

       "OpenH264 Video Codec provided by Cisco Systems, Inc."

4.  Any third-party software that makes use of the Cisco-provided binary must reproduce all of the above text, as well as this last condition, in the EULA and/or in another location where licensing information is to be presented to the end user.\x20\x20
\x20


                          v1.0
"""


if __name__ == "__main__":
    try:
        main()
    except (OSError, EOFError, HTTPException, ValueError) as error:
        sys.exit(f"OpenH264: {error}")
