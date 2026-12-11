# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later

import json
import hashlib
import importlib.util
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch


class AppImageTests(unittest.TestCase):
    def test_update_pair_rejects_modified_release_bytes(self):
        script = Path(__file__).resolve().parents[1] / "packaging/appimage/verify.py"
        spec = importlib.util.spec_from_file_location("verify_appimage", script)
        verify = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(verify)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            image = root / "Yucha-x86_64.AppImage"
            image.write_bytes(b"ELF test fixture")
            (root / (image.name + ".zsync")).write_text(
                "Filename: {0}\nURL: {0}\nLength: {1}\nSHA-1: {2}\n\n".format(
                    image.name, image.stat().st_size, hashlib.sha1(image.read_bytes()).hexdigest()))
            with patch.object(verify.subprocess, "check_output", return_value=
                              "  [     0] gh-releases-zsync|yrmuq|yucha|latest|" + image.name + ".zsync"):
                verify.verify(root, "stable")
                image.write_bytes(b"different release bytes")
                with self.assertRaisesRegex(SystemExit, "zsync"):
                    verify.verify(root, "stable")

    def test_static_gate_detects_core_host_libraries_and_allows_qt_helpers(self):
        script = Path(__file__).resolve().parents[1] / "packaging/appimage/host_libraries.py"
        spec = importlib.util.spec_from_file_location("host_libraries", script)
        libraries = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(libraries)
        for name in ("libc.so.6", "libGLX_mesa.so.0", "libvulkan.so.1", "libwayland-client.so.0",
                     "libX11-xcb.so.1", "libxcb.so.1", "libfontconfig.so.1", "swrast_dri.so"):
            with self.subTest(name=name):
                self.assertTrue(libraries.excluded(name))
        self.assertFalse(libraries.excluded("libxcb-cursor.so.0"))
        self.assertFalse(libraries.excluded("libQt6WaylandClient.so.6"))

    def test_launcher_relocates_pipewire(self):
        with tempfile.TemporaryDirectory(prefix="yucha appimage ") as directory:
            root = Path(directory)
            (root / "python/bin").mkdir(parents=True)
            shutil.copy(Path(__file__).resolve().parents[1] / "packaging/appimage/AppRun", root / "AppRun")
            python = root / "python/bin/python3"
            python.write_text('''#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
keys = ('LD_LIBRARY_PATH', 'SPA_PLUGIN_DIR', 'PIPEWIRE_MODULE_DIR', 'PIPEWIRE_CONFIG_DIR', 'YUCHA_LIBMPV')
Path(os.environ['TEST_RESULT']).write_text(json.dumps({
    'args': sys.argv[1:], 'env': {key: os.environ.get(key) for key in keys}}))
''')
            python.chmod(0o700)
            result = root / "result.json"
            env = {**os.environ, "TEST_RESULT": str(result), "YUCHA_LIBMPV": "",
                   "LD_LIBRARY_PATH": "/existing libraries", "SPA_PLUGIN_DIR": "",
                   "PIPEWIRE_MODULE_DIR": "", "PIPEWIRE_CONFIG_DIR": "/custom/pipewire"}
            subprocess.run(["sh", str(root / "AppRun"), "/video with spaces.mkv"], env=env, check=True)
            data = json.loads(result.read_text())
            self.assertEqual(data["args"], ["-m", "yucha", "/video with spaces.mkv"])
            library_dir = str(root / "usr/lib/yucha")
            self.assertEqual(data["env"], {
                "LD_LIBRARY_PATH": library_dir + ":/existing libraries",
                "SPA_PLUGIN_DIR": library_dir + "/spa-0.2",
                "PIPEWIRE_MODULE_DIR": library_dir + "/pipewire-0.3",
                "PIPEWIRE_CONFIG_DIR": "/custom/pipewire",
                "YUCHA_LIBMPV": library_dir + "/libmpv.so.2",
            })
