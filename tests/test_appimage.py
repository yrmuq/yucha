# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later

import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


class AppImageTests(unittest.TestCase):
    def test_project_contract_matches_flatpak_manifest(self):
        root = Path(__file__).resolve().parents[1]
        project = (root / ".github/project.yml").read_text(encoding="utf-8")
        manifest = json.loads((root / "packaging/flatpak/org.yqhome.yucha.json").read_text(encoding="utf-8"))
        self.assertIn("profile: desktop", project)
        self.assertIn(f"id: {manifest['app-id']}", project)
        self.assertEqual(manifest["app-id"], "org.yqhome.yucha")
        self.assertEqual(manifest["runtime"], "org.freedesktop.Platform")
        self.assertEqual(manifest["runtime-version"], "26.08")
        self.assertTrue((root / "packaging/install-deps.sh").is_file())
        self.assertTrue((root / "packaging/check.sh").is_file())
        self.assertTrue((root / "packaging/tests/native-flatpak.sh").is_file())
        self.assertTrue((root / "packaging/tests/gear-lever.mjs").is_file())

        self.assertIn("ecosystem: cargo", project)
        self.assertEqual(manifest["command"], "yucha")
        self.assertEqual(manifest["modules"][0]["sources"],
                         [{"type": "dir", "path": "../appimage/build/AppDir"}])
        self.assertIn("--socket=wayland", manifest["finish-args"])
        self.assertIn("--socket=fallback-x11", manifest["finish-args"])
        allowed_talk_names = {
            "--talk-name=org.freedesktop.secrets",
            "--talk-name=org.kde.kwalletd6",
            "--talk-name=org.kde.kwalletd5",
        }
        talk_names = {
            permission for permission in manifest["finish-args"]
            if permission.startswith("--talk-name=")
        }
        self.assertEqual(talk_names, allowed_talk_names)
        self.assertFalse(any(permission.startswith("--filesystem=home")
                             for permission in manifest["finish-args"]))
        self.assertTrue(all(permission.endswith(":ro") for permission in manifest["finish-args"]
                            if permission.startswith("--filesystem=")))
        for required_mount in (
            "--filesystem=~/.mozilla/firefox:ro",
            "--filesystem=xdg-config/mozilla/firefox:ro",
            "--filesystem=xdg-config/google-chrome:ro",
            "--filesystem=xdg-config/chromium:ro",
            "--filesystem=xdg-config/BraveSoftware/Brave-Browser:ro",
            "--filesystem=xdg-config/vivaldi:ro",
            "--filesystem=xdg-config/microsoft-edge:ro",
            "--filesystem=xdg-config/opera:ro",
        ):
            self.assertIn(required_mount, manifest["finish-args"])

    def test_launcher_uses_the_native_binary_in_both_channels(self):
        with tempfile.TemporaryDirectory(prefix="yucha appimage ") as directory:
            root = Path(directory)
            (root / "usr/bin").mkdir(parents=True)
            shutil.copy(Path(__file__).resolve().parents[1] / "packaging/appimage/AppRun", root / "AppRun")
            executable = root / "usr/bin/yucha-desktop"
            executable.write_text("""#!/bin/sh
printf '%s\\n' "$LD_LIBRARY_PATH" "$XDG_CACHE_HOME" "$@"
""")
            executable.chmod(0o700)
            arguments = ["/video with spaces.mkv", "/фильм (1).mkv", "https://youtu.be/q?a=b&c=d"]
            for launcher, cache in (("yucha", "/cache"), ("yucha-dev", "/cache/yucha-dev")):
                link = root / "usr/bin" / launcher
                link.symlink_to("../../AppRun")
                env = {**os.environ, "LD_LIBRARY_PATH": "/existing libraries", "XDG_CACHE_HOME": "/cache"}
                result = subprocess.check_output(["sh", str(link), *arguments], env=env, text=True)
                self.assertEqual(result.splitlines(), [
                    str(root / "usr/lib/yucha") + ":/existing libraries", cache, *arguments])
                link.unlink()

    def test_dev_channel_cannot_reuse_stable_state(self):
        with tempfile.TemporaryDirectory() as home:
            root = Path(__file__).resolve().parents[1]
            env = {**os.environ, "PYTHONPATH": str(root), "HOME": home,
                   "XDG_DATA_HOME": home, "XDG_RUNTIME_DIR": home, "XDG_CONFIG_HOME": home}
            for channel, profile, name in (("stable", "yucha", "yucha"),
                                           ("draft", "yucha-dev", "yucha dev")):
                script = """
import json
from yucha import APP_NAME
from yucha.configstore import config_dir, runtime_dir
from yucha.proxy import data_dir
print(json.dumps([APP_NAME, *(str(p) for p in (config_dir(), runtime_dir(), data_dir()))]))
"""
                result = subprocess.check_output(
                    [sys.executable, "-c", script], cwd=home, text=True,
                    env={**env, "YUCHA_CHANNEL": channel})
                self.assertEqual(json.loads(result), [name] + [str(Path(home) / profile)] * 3)
