# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later

import json
import hashlib
import importlib.util
import itertools
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch


class AppImageTests(unittest.TestCase):
    def test_update_pair_and_checksums_reject_modified_release_bytes(self):
        script = Path(__file__).resolve().parents[1] / "packaging/appimage/verify.py"
        spec = importlib.util.spec_from_file_location("verify_appimage", script)
        verify = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(verify)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            image = root / "yucha-x86_64.AppImage"
            image.write_bytes(b"ELF test fixture")
            (root / (image.name + ".zsync")).write_text(
                "Filename: {0}\nURL: {0}\nLength: {1}\nSHA-1: {2}\n\n".format(
                    image.name, image.stat().st_size, hashlib.sha1(image.read_bytes()).hexdigest()))
            with patch.object(verify.subprocess, "check_output", return_value=
                              "gh-releases-zsync|yrmuq|yucha|latest|" + image.name + ".zsync"):
                verify.verify(root, write=True)
                verify.verify(root)
                (root / "SHA256SUMS").write_text("incorrect checksum\n")
                with self.assertRaisesRegex(SystemExit, "checksums"):
                    verify.verify(root)
                image.write_bytes(b"different release bytes")
                with self.assertRaisesRegex(SystemExit, "zsync"):
                    verify.verify(root, write=True)

    def test_abi_gate_rejects_newer_dependencies_but_ignores_provided_versions(self):
        script = Path(__file__).resolve().parents[1] / "packaging/appimage/check-abi.py"
        spec = importlib.util.spec_from_file_location("check_abi", script)
        abi = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(abi)
        output = """Version definition section '.gnu.version_d' contains 1 entry:
  Name: GLIBC_2.43
Version needs section '.gnu.version_r' contains 1 entry:
  Name: GLIBC_2.39
"""
        with tempfile.TemporaryDirectory() as directory:
            library = Path(directory) / "library.so"
            library.write_bytes(b"\x7fELFtest fixture")
            (library.parent / "library-link.so").symlink_to(library.name)
            with patch.object(abi.subprocess, "check_output", return_value=output) as readelf:
                abi.check([library.parent])
                self.assertEqual(readelf.call_count, 1)
                readelf.return_value = output + "  Name: GLIBC_2.43\n"
                with self.assertRaisesRegex(SystemExit, r"requires GLIBC_2\.43"):
                    abi.check([library.parent])

    def test_launcher_selects_host_libraries_or_fallbacks_and_relocates_pipewire(self):
        with tempfile.TemporaryDirectory(prefix="yucha appimage ") as directory:
            root = Path(directory)
            (root / "python/bin").mkdir(parents=True)
            shutil.copy(Path(__file__).resolve().parents[1] / "packaging/appimage/AppRun", root / "AppRun")
            python = root / "python/bin/python3"
            python.write_text('''#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
if '-c' in sys.argv:
    probe = 'FONTCONFIG' if 'libfontconfig.so.1' in sys.argv[-1] else 'LIBVA'
    sys.exit(int(os.environ[f'TEST_{probe}_EXIT']))
keys = ('LD_LIBRARY_PATH', 'LIBVA_DRIVERS_PATH', 'SPA_PLUGIN_DIR',
        'PIPEWIRE_MODULE_DIR', 'PIPEWIRE_CONFIG_DIR', 'YUCHA_LIBMPV',
        'FONTCONFIG_PATH', 'FONTCONFIG_FILE')
Path(os.environ['TEST_RESULT']).write_text(json.dumps({
    'args': sys.argv[1:], 'env': {key: os.environ.get(key) for key in keys}}))
''')
            python.chmod(0o700)
            result = root / "result.json"
            env = {**os.environ, "TEST_RESULT": str(result), "YUCHA_LIBMPV": "",
                   "LD_LIBRARY_PATH": "/existing libraries", "LIBVA_DRIVERS_PATH": "/custom/drivers",
                   "SPA_PLUGIN_DIR": "", "PIPEWIRE_MODULE_DIR": "", "PIPEWIRE_CONFIG_DIR": ""}
            for key in ("FONTCONFIG_PATH", "FONTCONFIG_FILE"):
                env.pop(key, None)
            library_dir = str(root / "usr/lib/yucha")
            for libva_exit, fontconfig_exit in itertools.product((0, 1), repeat=2):
                with self.subTest(libva_exit=libva_exit, fontconfig_exit=fontconfig_exit):
                    env.update(TEST_LIBVA_EXIT=str(libva_exit), TEST_FONTCONFIG_EXIT=str(fontconfig_exit))
                    subprocess.run(["sh", str(root / "AppRun"), "/video with spaces.mkv"], env=env, check=True)
                    data = json.loads(result.read_text())
                    self.assertEqual(data["args"], ["-m", "yucha", "/video with spaces.mkv"])
                    paths = [library_dir, "/existing libraries"]
                    if fontconfig_exit:
                        paths.insert(0, library_dir + "/fontconfig-fallback")
                    if libva_exit:
                        paths.insert(0, library_dir + "/libva-fallback")
                    self.assertEqual(data["env"]["LD_LIBRARY_PATH"], ":".join(paths))
                    self.assertEqual(data["env"]["YUCHA_LIBMPV"], library_dir + "/libmpv.so.2")
                    self.assertEqual(data["env"]["LIBVA_DRIVERS_PATH"], "/custom/drivers")
                    self.assertEqual(data["env"]["SPA_PLUGIN_DIR"], library_dir + "/spa-0.2")
                    self.assertEqual(data["env"]["PIPEWIRE_MODULE_DIR"], library_dir + "/pipewire-0.3")
                    self.assertEqual(data["env"]["PIPEWIRE_CONFIG_DIR"], str(root / "usr/share/pipewire"))
                    fonts = root / "usr/etc/fonts"
                    self.assertEqual(data["env"]["FONTCONFIG_PATH"], str(fonts) if fontconfig_exit else None)
                    self.assertEqual(data["env"]["FONTCONFIG_FILE"], str(fonts / "fonts.conf") if fontconfig_exit else None)
            overrides = {key: "/custom/" + key for key in
                         ("SPA_PLUGIN_DIR", "PIPEWIRE_MODULE_DIR", "PIPEWIRE_CONFIG_DIR", "FONTCONFIG_PATH", "FONTCONFIG_FILE")}
            subprocess.run(["sh", str(root / "AppRun")], env={**env, **overrides}, check=True)
            self.assertTrue(overrides.items() <= json.loads(result.read_text())["env"].items())
