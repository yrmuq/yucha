#!/usr/bin/env python3
# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
"""Check the final AppImage/update pair and write or verify release checksums."""

import argparse
import hashlib
import subprocess
from pathlib import Path


def digest(path, algorithm="sha256"):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, algorithm).hexdigest()


def verify_zsync(image, zsync, url):
    fields = dict(line.split(": ", 1) for line in zsync.read_bytes().split(b"\n\n", 1)[0].decode().splitlines()
                  if ": " in line)
    if (fields.get("Filename") != image.name or fields.get("URL") != url
            or fields.get("Length") != str(image.stat().st_size) or fields.get("SHA-1") != digest(image, "sha1")):
        raise SystemExit("zsync does not match the final AppImage")


def verify(folder, write=False, channel="stable", url=None):
    image = folder / "yucha-x86_64.AppImage"
    zsync = folder / (image.name + ".zsync")
    update = subprocess.check_output(["readelf", "-p", ".upd_info", str(image)], text=True)
    files = [image]
    if channel == "draft":
        if "|" in update or zsync.exists():
            raise SystemExit("Draft AppImage contains update metadata")
    else:
        if channel == "prerelease":
            expected = "zsync|https://yrmuq.github.io/yucha/" + zsync.name
            if not url:
                raise SystemExit("Missing prerelease download URL")
        else:
            expected = "gh-releases-zsync|yrmuq|yucha|latest|" + zsync.name
            url = image.name
        if expected not in update:
            raise SystemExit("Incorrect AppImage update source")
        verify_zsync(image, zsync, url)
        files.append(zsync)
    flatpak = folder / "yucha-x86_64-test.flatpak"
    if flatpak.is_file():
        files.append(flatpak)
    checksums = "".join(digest(path) + "  " + path.name + "\n" for path in files)
    target = folder / "SHA256SUMS"
    if write:
        target.write_text(checksums)
    elif target.read_text() != checksums:
        raise SystemExit("Release checksums do not match")
    print("Verified AppImage update metadata, zsync and release checksums")


if __name__ == "__main__":
    import os

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--write", action="store_true")
    parser.add_argument("--channel", choices=("stable", "prerelease", "draft"), default="stable")
    args = parser.parse_args()
    verify(args.folder, args.write, args.channel, os.environ.get("YUCHA_PRERELEASE_URL"))
