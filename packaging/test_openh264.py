"""Exercise the installer with an isolated home and an in-memory HTTP response."""

import bz2
import hashlib
import os
import subprocess
import sys
import unittest
from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

import openh264 as codec


class Installer(unittest.TestCase):
    def setUp(self) -> None:
        home = self.enterContext(TemporaryDirectory())
        self.enterContext(patch.dict(os.environ, HOME=home, XDG_DATA_HOME=home))
        self.root = Path(home) / "softvideo/openh264"
        self.module = self.root / codec.MODULE
        self.download = self.enterContext(patch.object(codec, "urlopen"))
        self.response = self.download.return_value.__enter__.return_value
        self.response.geturl.return_value = codec.URL

    def run_command(self, *command: str) -> str:
        with (
            patch("sys.argv", ["openh264.py", *command]),
            redirect_stdout(StringIO()) as out,
        ):
            codec.main()
        self.assertIn(
            "OpenH264 Video Codec provided by Cisco Systems, Inc.", out.getvalue()
        )
        return out.getvalue()

    def test_the_damn_script_carries_the_license_on_its_own(self) -> None:
        script = Path(os.environ["HOME"]) / "openh264.py"
        script.write_bytes(Path(codec.__file__).read_bytes())
        terms = subprocess.check_output(
            [sys.executable, "-I", script, "license"], cwd=script.parent
        )
        self.assertEqual(terms, self.run_command("license").encode())
        self.assertFalse(self.root.exists())

    def test_no_damn_network_until_enable_and_only_once(self) -> None:
        data = b"test module"
        self.response.read.return_value = bz2.compress(data)
        terms = self.run_command("license").encode()
        self.run_command("status")
        self.assertFalse(self.root.exists())
        self.run_command("disable")
        self.download.assert_not_called()
        with patch.object(codec, "SHA256", hashlib.sha256(data).hexdigest()):
            self.run_command("enable", "cisco")
            self.assertEqual(self.module.read_bytes(), data)
            self.assertEqual((self.root / "OPENH264_LICENSE.txt").read_bytes(), terms)
            self.assertEqual(codec.selection(self.root), codec.State.CISCO)
            self.run_command("disable")
            self.assertEqual(codec.selection(self.root), codec.State.DISABLED)
            self.assertEqual(self.module.read_bytes(), data)
            self.run_command("enable", "cisco")
            self.assertEqual(codec.selection(self.root), codec.State.CISCO)
        self.download.assert_called_once_with(
            f"https://ciscobinary.openh264.org/{codec.MODULE}.bz2"
        )

    def test_system_is_the_damn_default_and_never_downloads(self) -> None:
        self.assertEqual(codec.selection(self.root), codec.State.SYSTEM)
        self.run_command("disable")
        self.run_command("enable", "system")
        self.assertEqual((self.root / "state").read_bytes(), b"system\n")
        self.assertEqual(codec.selection(self.root), codec.State.SYSTEM)
        self.download.assert_not_called()

    def test_bad_damn_download_never_gets_installed(self) -> None:
        self.run_command("disable")
        for response, error in [
            (bz2.compress(b"wrong build"), ValueError),
            (b"broken", OSError),
        ]:
            self.response.read.return_value = response
            with self.assertRaises(error):
                self.run_command("enable", "cisco")
            self.assertFalse(self.module.exists())
            self.assertEqual((self.root / "state").read_bytes(), b"disabled\n")

    def test_corruption_requires_a_damn_verified_replacement(self) -> None:
        self.root.mkdir(parents=True)
        (self.root / "state").write_bytes(b"cisco\n")
        self.module.write_bytes(b"corrupt")
        with self.assertRaises(ValueError):
            self.run_command("status")
        self.download.assert_not_called()
        self.response.read.return_value = bz2.compress(b"still corrupt")
        with self.assertRaises(ValueError):
            self.run_command("enable", "cisco")
        self.assertEqual(self.module.read_bytes(), b"corrupt")
        self.run_command("disable")
        self.assertEqual((self.root / "state").read_bytes(), b"disabled\n")

    def test_relative_data_home_uses_the_damn_home_directory(self) -> None:
        with patch.dict(os.environ, XDG_DATA_HOME="relative"):
            self.run_command("disable")
        fallback = Path(os.environ["HOME"]) / ".local/share/softvideo/openh264"
        self.assertEqual((fallback / "state").read_bytes(), b"disabled\n")
        self.assertFalse(self.root.exists())
