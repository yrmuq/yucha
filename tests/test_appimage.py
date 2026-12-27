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

    def test_launcher_uses_the_package_runtime(self):
        with tempfile.TemporaryDirectory(prefix="yucha appimage ") as directory:
            root = Path(directory)
            (root / "python/bin").mkdir(parents=True)
            shutil.copy(Path(__file__).resolve().parents[1] / "packaging/appimage/AppRun", root / "AppRun")
            python = root / "python/bin/python3"
            python.write_text('''#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
keys = ('LD_LIBRARY_PATH', 'YUCHA_LIBMPV')
Path(os.environ['TEST_RESULT']).write_text(json.dumps({
    'args': sys.argv[1:], 'env': {key: os.environ.get(key) for key in keys}}))
''')
            python.chmod(0o700)
            result = root / "result.json"
            env = {**os.environ, "TEST_RESULT": str(result), "YUCHA_LIBMPV": "",
                   "LD_LIBRARY_PATH": "/existing libraries"}
            subprocess.run(["sh", str(root / "AppRun"), "/video with spaces.mkv"], env=env, check=True)
            data = json.loads(result.read_text())
            self.assertEqual(data["args"], ["-m", "yucha", "/video with spaces.mkv"])
            library_dir = str(root / "usr/lib/yucha")
            self.assertEqual(data["env"], {
                "LD_LIBRARY_PATH": library_dir + ":/existing libraries",
                "YUCHA_LIBMPV": library_dir + "/libmpv.so.2",
            })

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
