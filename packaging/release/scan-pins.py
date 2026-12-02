# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later

import json
import re
import urllib.request
from pathlib import Path


def request(url, headers=None):
    with urllib.request.urlopen(urllib.request.Request(url, headers=headers or {}), timeout=30) as reply:
        return reply.headers, json.load(reply)


def replace(path, pattern, replacement):
    text = path.read_text()
    result, count = re.subn(pattern, replacement, text)
    if count != 1:
        raise SystemExit(f"Expected one pin in {path}")
    path.write_text(result)


def main():
    _, trivy = request("https://api.github.com/repos/aquasecurity/trivy/releases/latest")
    version = trivy["tag_name"].removeprefix("v")
    if re.fullmatch(r"\d+\.\d+\.\d+", version) is None:
        raise SystemExit("Invalid upstream Trivy version")
    asset, = (asset for asset in trivy["assets"] if asset["name"] == f"trivy_{version}_Linux-64bit.tar.gz")
    digest = asset["digest"]
    if re.fullmatch(r"sha256:[a-f0-9]{64}", digest or "") is None:
        raise SystemExit("No upstream SHA-256 for the Trivy distribution")
    scan = Path("packaging/security/scan.sh")
    replace(scan, r"(?m)^TRIVY_VERSION=.*$", f"TRIVY_VERSION={version}")
    replace(scan, r"(?m)^TRIVY_SHA=.*$", f"TRIVY_SHA={digest[7:]}")

    _, auth = request("https://auth.docker.io/token?service=registry.docker.io&scope=repository:library/ubuntu:pull")
    headers, manifest = request("https://registry-1.docker.io/v2/library/ubuntu/manifests/24.04", {
        "Authorization": "Bearer " + auth["token"],
        "Accept": "application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.list.v2+json",
    })
    digest = headers.get("Docker-Content-Digest", "")
    if re.fullmatch(r"sha256:[a-f0-9]{64}", digest) is None or not manifest.get("manifests"):
        raise SystemExit("Unable to verify the Ubuntu image index digest")
    replace(Path("packaging/appimage/build-ci.sh"), r"ubuntu:24\.04@sha256:[a-f0-9]{64}", f"ubuntu:24.04@{digest}")


if __name__ == "__main__":
    main()
