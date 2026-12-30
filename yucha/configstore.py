# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
"""Saved room login and appearance. The file is the user's, mode 0600."""

import json
import math
import os
from pathlib import Path

from yucha import PROFILE

YOUTUBE_QUALITIES = (480, 720, 1080, 1440, 2160)


def youtube_quality(value):
    return value if type(value) is int and value in YOUTUBE_QUALITIES else 720


def config_dir():
    base = os.environ.get("XDG_CONFIG_HOME")
    root = Path(base) if base else Path.home() / ".config"
    path = root / PROFILE
    path.mkdir(parents=True, exist_ok=True)
    try:
        os.chmod(path, 0o700)
    except OSError:
        pass
    return path


def port_number(value):
    try:
        port = int(str(value).strip())
    except (TypeError, ValueError):
        return None
    if 1 <= port <= 65535:
        return port
    return None


def boolean(value, default=False):
    if isinstance(value, bool):
        return value
    if isinstance(value, (str, int)):
        text = str(value).strip().lower()
        if text in ("true", "1", "yes", "on"):
            return True
        if text in ("false", "0", "no", "off"):
            return False
    return default


def bounded_int(value, default, low, high):
    try:
        number = int(value)
    except (TypeError, ValueError, OverflowError):
        return default
    return max(low, min(high, number))


def hex_color(value, default):
    text = str(value or "").strip()
    if len(text) == 7 and text.startswith("#"):
        digits = text[1:]
        if all(char in "0123456789abcdefABCDEF" for char in digits):
            return "#" + digits.upper()
    return default


def font_name(value, default="sans-serif"):
    text = " ".join(str(value or "").split())
    if not text or len(text) > 80:
        return default
    return text


def dev_settings(value):
    """Keep known development controls within the ranges used by the dialog."""
    if not isinstance(value, dict):
        return {}
    result = {}
    ranges = {
        "panel": (380, 240, 900), "bar": (57, 36, 160),
        "bar_alpha": (90, 0, 100), "panel_alpha": (90, 0, 100),
        "osd_alpha": (90, 0, 100), "bar_inset": (30, 0, 40),
        "settings_h": (545, 240, 900), "settings_w": (580, 360, 1100),
        "settings_pad": (23, 0, 160), "settings_top": (23, 0, 160),
        "gamma": (10, 1, 96),
        "chat_max": (340, 0, 2160), "bar_min": (500, 0, 3840),
    }
    for key, limits in ranges.items():
        if key in value:
            result[key] = bounded_int(value[key], *limits)
    for key in ("slider_numbers", "bold_names", "panel_center", "panel_drag", "chapters"):
        if isinstance(value.get(key), bool):
            result[key] = value[key]
    for key in ("ui", "alfa", "titles", "osd", "sub"):
        row = value.get(key)
        if not isinstance(row, dict):
            continue
        cleaned = {}
        if "size" in row:
            cleaned["size"] = bounded_int(row["size"], 13, 1, 96)
        if isinstance(row.get("bold"), bool):
            cleaned["bold"] = row["bold"]
        if "family" in row:
            cleaned["family"] = font_name(row["family"])
        for shade in ("dark", "light"):
            color = hex_color(row.get(shade), None)
            if color:
                cleaned[shade] = color
        result[key] = cleaned
    face = value.get("face")
    if isinstance(face, dict):
        result["face"] = {}
        for key in ("bg", "field", "border", "button", "button_fg", "ready", "away", "locked"):
            row = face.get(key)
            if isinstance(row, dict):
                result["face"][key] = {
                    shade: color for shade in ("dark", "light")
                    if (color := hex_color(row.get(shade), None))
                }
    buttons = value.get("bar_buttons")
    if isinstance(buttons, dict):
        result["bar_buttons"] = {
            key: buttons[key] for key in ("play", "ready", "volume", "tracks", "chat", "room")
            if isinstance(buttons.get(key), bool)
        }
    return result


def wheel_rgb(dx, dy, radius):
    """One point on the color disc. The rim is a hue, the middle is white."""
    dist = math.hypot(dx, dy)
    if radius <= 0 or dist > radius:
        return None
    hue = (math.degrees(math.atan2(dy, dx)) + 360.0) % 360.0
    return _hsv_rgb(hue, dist / radius, 1.0)


def move_entry(items, source, dest):
    """Move one list entry. `dest` is the slot before the move."""
    if source < 0 or source >= len(items):
        return
    item = items.pop(source)
    if dest > source:
        dest -= 1
    dest = max(0, min(len(items), dest))
    items.insert(dest, item)


def _hsv_rgb(hue, sat, val):
    column = val * sat
    sector = (hue / 60.0) % 6.0
    mix = column * (1 - abs(sector % 2 - 1))
    base = val - column
    if sector < 1:
        red, green, blue = column, mix, 0
    elif sector < 2:
        red, green, blue = mix, column, 0
    elif sector < 3:
        red, green, blue = 0, column, mix
    elif sector < 4:
        red, green, blue = 0, mix, column
    elif sector < 5:
        red, green, blue = mix, 0, column
    else:
        red, green, blue = column, 0, mix
    return (
        int(round((red + base) * 255)),
        int(round((green + base) * 255)),
        int(round((blue + base) * 255)),
    )


def runtime_dir():
    base = os.environ.get("XDG_RUNTIME_DIR")
    root = Path(base) if base else config_dir()
    path = root / PROFILE
    path.mkdir(parents=True, exist_ok=True)
    try:
        os.chmod(path, 0o700)
    except OSError:
        pass
    return path


DEFAULTS = {
    "connection": {
        "host": "",
        "port": 8999,
        "name": "",
        "password": "",
        "room": "",
    },
    "appearance": {
        "theme": "auto",
        "chatColor": "#F4F1EA",
        "accentColor": "#9A3A52",
        "accentColor2": "#1F6A8A",
        "chatFontSize": 17,
        "uiFontSize": 13,
        "checkUpdates": True,
        "autoplayNext": False,
        "fastforwardOnDesync": True,
        "slowOnDesync": True,
        "volumeMax": 100,
        "volumeOverlay": "horizontal",
        "mainPanel": "right",
        "language": "System",
        "youtubeQuality": 720,
        "subFont": "sans-serif",
        "subFontSize": 55,
        "subColor": "#FFFFFF",
        "panelWidth": 380,
        "devTab": False,
        "debugMode": False,
        "dev": {},
        "style": "modern",
    },
}


class ConfigStore(object):
    def __init__(self):
        self.path = config_dir() / "config.json"
        self.data = json.loads(json.dumps(DEFAULTS))
        self.load()

    def load(self):
        if not self.path.is_file():
            return
        try:
            loaded = json.loads(self.path.read_text(encoding="utf-8"))
        except (OSError, ValueError, RecursionError):
            return
        if not isinstance(loaded, dict):
            return
        for section in ("connection", "appearance"):
            if isinstance(loaded.get(section), dict):
                self.data[section].update(loaded[section])
        conn = self.data["connection"]
        for key in ("host", "name", "room", "password"):
            if not isinstance(conn.get(key), str):
                conn[key] = ""
        conn["port"] = port_number(conn.get("port")) or DEFAULTS["connection"]["port"]
        look = self.data["appearance"]
        for key in ("chatColor", "accentColor", "accentColor2"):
            look[key] = hex_color(look.get(key), DEFAULTS["appearance"][key])
        if not isinstance(look.get("language"), str):
            look["language"] = "System"
        look["volumeMax"] = bounded_int(look.get("volumeMax"), 100, 100, 200)
        look["youtubeQuality"] = youtube_quality(look.get("youtubeQuality"))
        look["uiFontSize"] = bounded_int(look.get("uiFontSize"), 13, 10, 16)
        look["chatFontSize"] = bounded_int(look.get("chatFontSize"), 17, 14, 20)
        for key, default in DEFAULTS["appearance"].items():
            if isinstance(default, bool):
                look[key] = boolean(look.get(key), default)
        look["subFontSize"] = bounded_int(look.get("subFontSize"), 55, 52, 58)
        look["subColor"] = hex_color(look.get("subColor"), "#FFFFFF")
        look["subFont"] = font_name(look.get("subFont"))
        look["panelWidth"] = bounded_int(look.get("panelWidth"), 380, 240, 900)
        look["dev"] = dev_settings(look.get("dev"))
        if look.get("mainPanel") not in ("right", "left"):
            look["mainPanel"] = "right"
        if look.get("style") not in ("classic", "modern"):
            look["style"] = "modern"
        if look.get("theme") not in ("auto", "dark", "light"):
            look["theme"] = "dark"

    def save(self):
        payload = json.dumps(self.data, indent=2, ensure_ascii=False) + "\n"
        tmp = self.path.with_suffix(".json.tmp")
        tmp.write_text(payload, encoding="utf-8")
        os.chmod(tmp, 0o600)
        tmp.replace(self.path)

    def has_connection(self):
        conn = self.data["connection"]
        return bool(
            str(conn.get("host") or "").strip()
            and str(conn.get("name") or "").strip()
            and str(conn.get("room") or "").strip()
        )
