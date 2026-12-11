"""Verify the final AppImage and its stable update information."""

import argparse
import hashlib
import subprocess
from pathlib import Path


def digest(path, algorithm="sha256"):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, algorithm).hexdigest()


def verify(folder, channel):
    image = folder / "Yucha-x86_64.AppImage"
    zsync = image.with_name(image.name + ".zsync")
    section = subprocess.check_output(["readelf", "-p", ".upd_info", str(image)], text=True)
    update = [line.split("]", 1)[1].strip() for line in section.splitlines() if "]" in line]
    if channel == "draft":
        if update or zsync.exists() or (folder / "SHA256SUMS").exists():
            raise SystemExit("Draft includes stable update data")
        return
    expected = f"gh-releases-zsync|yrmuq|yucha|latest|{zsync.name}"
    if update != [expected]:
        raise SystemExit("Incorrect AppImage update source")
    header = zsync.read_bytes().split(b"\n\n", 1)[0].decode()
    fields = dict(line.split(": ", 1) for line in header.splitlines())
    if (fields.get("Filename") != image.name or fields.get("URL") != image.name
            or fields.get("Length") != str(image.stat().st_size) or fields.get("SHA-1") != digest(image, "sha1")):
        raise SystemExit("zsync does not match the final AppImage")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("folder", type=Path)
    parser.add_argument("--channel", choices=("draft", "stable"), default="stable")
    args = parser.parse_args()
    verify(args.folder, args.channel)
