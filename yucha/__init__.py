# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
"""yucha — mpv window plus the Syncplay client, without Syncplay's window."""

import os
from pathlib import Path

DEV_BUILD = os.environ.get("YUCHA_CHANNEL") in ("draft", "dev", "test")
APP_NAME = "yucha dev" if DEV_BUILD else "yucha"
PROFILE = "yucha-dev" if DEV_BUILD else "yucha"

__version__ = (Path(__file__).resolve().parents[1] / "VERSION").read_text(encoding="utf-8").strip()


def version_tuple(text):
    raw = str(text).strip()
    if raw[:1] in ("v", "V"):
        raw = raw[1:]
    parts = []
    for piece in raw.split("."):
        digits = ""
        for char in piece:
            if not char.isdigit():
                break
            digits += char
        if not digits:
            return None
        parts.append(int(digits))
    return tuple(parts) or None


def newer_stable(current, releases):
    """Newest published release newer than current on the stable channel."""
    current_v = version_tuple(current)
    if current_v is None:
        return None
    best = None
    best_v = None
    for item in releases:
        if (not isinstance(item, dict) or item.get("draft")
                or item.get("prerelease")):
            continue
        found = version_tuple(item.get("tag_name") or "")
        if found is None or found <= current_v:
            continue
        if best_v is None or found > best_v:
            best_v = found
            best = found
    if best is None:
        return None
    return ".".join(str(part) for part in best)


def fetch_newer_stable(current, proxy_url=""):
    """Check the update channel of the installed package."""
    import json
    import urllib.request
    request = urllib.request.Request(
        "https://api.github.com/repos/yrmuq/yucha/releases?per_page=30",
        headers={"Accept": "application/vnd.github+json", "User-Agent": "yucha"},
    )
    if proxy_url is None:
        raise ConnectionError("Proxy unavailable")
    if proxy_url:
        from curl_cffi import CurlOpt, requests
        response = requests.get(request.full_url, headers=dict(request.header_items()),
                                proxy=proxy_url, curl_options={CurlOpt.NOPROXY: ""}, timeout=8)
        response.raise_for_status()
        payload = response.json()
    else:
        with urllib.request.urlopen(request, timeout=8) as response:
            payload = json.loads(response.read().decode("utf-8"))
    if not isinstance(payload, list):
        raise ValueError("Invalid response from GitHub Releases")
    return newer_stable(current, payload)
