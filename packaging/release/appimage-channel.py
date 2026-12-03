# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
"""Point the dependency AppImage channel at the highest published version."""

import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "appimage"))
from verify import digest, verify_zsync

APPIMAGE = "yucha-x86_64.AppImage"


def channel_target(releases):
    candidates = []
    for release in releases:
        version = re.fullmatch(r"v(\d+)\.(\d+)\.(\d+)", release["tag_name"])
        if not version or release["draft"] or not release["published_at"]:
            continue
        numbers = tuple(map(int, version.groups()))
        if release["prerelease"] != (numbers[2] > 0):
            continue
        for asset in release["assets"]:
            if asset["name"] == APPIMAGE and asset["state"] == "uploaded":
                candidates.append((numbers, release["tag_name"], asset))
                break
    if not candidates:
        raise SystemExit("No published AppImage can serve the prerelease channel")
    return max(candidates, key=lambda item: item[0])[1:]


def main():
    repo = os.environ["GITHUB_REPOSITORY"]
    pages = json.loads(subprocess.check_output(
        ["gh", "api", "--paginate", "--slurp", f"repos/{repo}/releases?per_page=100"], text=True))
    tag, asset = channel_target(release for page in pages for release in page)
    target = f"https://github.com/{repo}/releases/download/{tag}/{APPIMAGE}"
    site = Path("update-site")
    site.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory() as working:
        image = Path(working) / APPIMAGE
        subprocess.run(["gh", "release", "download", tag, "--repo", repo,
                        "--pattern", APPIMAGE, "--dir", working], check=True)
        if asset["digest"] != "sha256:" + digest(image):
            raise SystemExit(f"Published checksum does not match {tag}/{APPIMAGE}")
        channel = site / (APPIMAGE + ".zsync")
        subprocess.run(["zsyncmake", "-u", target, "-o", str(channel), str(image)], check=True)
        verify_zsync(image, channel, target)
    print(f"Prerelease update channel points to {tag}")


if __name__ == "__main__":
    main()
