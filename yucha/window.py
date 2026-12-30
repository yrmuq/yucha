# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
"""The yucha window. Fields and buttons are real widgets. mpv only draws
the picture into the video area."""

import html
import json
from copy import deepcopy
import math
import os
import re
import threading
import time
from pathlib import Path
from urllib.parse import urlencode

from shiboken6 import isValid

from PySide6.QtCore import QEvent, QObject, QPoint, QPointF, QRect, QRectF, QSize, Qt, QTimer, QUrl, Signal
from PySide6.QtGui import (
    QBrush,
    QColor,
    QConicalGradient,
    QCursor,
    QDesktopServices,
    QFont,
    QFontDatabase,
    QFontMetrics,
    QGuiApplication,
    QImage,
    QKeySequence,
    QPainter,
    QPainterPath,
    QPalette,
    QPen,
    QPixmap,
    QRadialGradient,
    QShortcut,
)
from PySide6.QtNetwork import QNetworkAccessManager, QNetworkReply, QNetworkRequest
from PySide6.QtWidgets import (
    QAbstractItemView,
    QAbstractScrollArea,
    QApplication,
    QCheckBox,
    QComboBox,
    QDialog,
    QFileDialog,
    QMessageBox,
    QFontComboBox,
    QFormLayout,
    QFrame,
    QGridLayout,
    QHBoxLayout,
    QLabel,
    QLayout,
    QLineEdit,
    QListWidget,
    QListWidgetItem,
    QMainWindow,
    QPushButton,
    QScrollArea,
    QScrollBar,
    QSizePolicy,
    QSlider,
    QStyle,
    QStyleOptionSlider,
    QSpinBox,
    QStyledItemDelegate,
    QTabWidget,
    QTextEdit,
    QVBoxLayout,
    QWidget,
)
from yucha import APP_NAME, __version__, fetch_newer_stable
from yucha.configstore import DEFAULTS, YOUTUBE_QUALITIES, dev_settings, font_name, hex_color, move_entry, wheel_rgb, youtube_quality
from yucha.diagnostics import diag, sanitize_url
from yucha.engine import Picture
from yucha.i18n import languages, tr, tr_error, trf
from yucha.player_ui import replace_seek_toast, room_file_notes
from yucha.proxy import (
    PROXY_MODES, download_core, find_core, validate_proxy_settings,
    load_proxy_settings, parse_proxy_link,
)
from yucha.system import Notifier, SleepInhibit, join_line, people_joined, show_window_menu
from yucha.youtube import (
    audio_tracks, cookie_file, detected_browsers, extract_youtube_cookies, has_account_cookies,
    playback_options, quality_label,
    quality_tracks, resolution, save_cookies, stream_title, subtitle_tracks, track_language, video_url, youtube_format,
)

HIDE_AFTER = 3.0
CHAT_LIFE = 5.0
READY_LIFE = 2.0
VOLUME_LIFE = 2.0
PANEL_WIDTH = 380
PANEL_MIN = 240
PANEL_MAX = 900
EDGE_PX = 12
GRIP_PX = 8
BAR_HEIGHT = 57
POP_GAP = 8
FLOAT_GAP = 12
CHAT_EXTRA = 52
SEEK_STEPS = 100000
CHAT_BOX = 300
VOLUME_MAX = 200
CHAT_CAP = 300
SLIDE = 0.2
UPDATE_CHANNEL = os.environ.get("YUCHA_CHANNEL", "stable")


def _volume_limit(value):
    try:
        number = int(value)
    except (TypeError, ValueError):
        number = 100
    number = max(100, min(VOLUME_MAX, number))
    return 100 + ((number - 100) // 5) * 5


def _system_dark():
    hints = QGuiApplication.styleHints()
    scheme = getattr(hints, "colorScheme", None)
    kinds = getattr(Qt, "ColorScheme", None)
    if scheme is not None and kinds is not None:
        current = scheme()
        if current == kinds.Dark:
            return True
        if current == kinds.Light:
            return False
    window = QApplication.palette().color(QPalette.ColorRole.Window)
    ink = QApplication.palette().color(QPalette.ColorRole.WindowText)
    return window.lightness() < ink.lightness()


def _dev_ink(row, theme):
    if not isinstance(row, dict):
        return ""
    picked = row.get("light" if theme == "light" else "dark") or row.get("color") or ""
    return str(picked)


def _dev_values(appearance, overrides=None):
    family = QFontDatabase.systemFont(QFontDatabase.SystemFont.GeneralFont).family() or "sans-serif"
    dark = _palette("dark")["fg"]
    light = _palette("light")["fg"]
    white = "#FFFFFF"
    dark_pal = _palette("dark")
    light_pal = _palette("light")
    face = {}
    for key in ("bg", "field", "border", "button", "button_fg"):
        face[key] = {"dark": dark_pal[key], "light": light_pal[key]}
    face["ready"] = {"dark": "#3EAD62", "light": "#3EAD62"}
    face["away"] = {"dark": "#C4453C", "light": "#C4453C"}
    face["locked"] = {"dark": "#2A2D36", "light": "#E4E0D8"}
    values = {
        "ui": {"size": 13, "bold": False, "family": family, "dark": dark, "light": light},
        "alfa": {"size": 10, "bold": False, "family": family, "dark": dark, "light": light},
        "osd": {"size": 17, "bold": False, "family": family, "dark": dark, "light": light},
        "sub": {"size": 55, "bold": False, "family": "sans-serif", "dark": white, "light": white},
        "titles": {"size": 11, "bold": True, "family": family, "dark": dark, "light": light},
        "gamma": 10,
        "chat_max": 340,
        "panel_center": True,
        "panel_drag": True,
        "bar_min": 500,
        "chapters": False,
        "face": face,
        "panel": PANEL_WIDTH,
        "bar": BAR_HEIGHT,
        "bar_alpha": 90,
        "panel_alpha": 90,
        "osd_alpha": 90,
        "bar_inset": 30,
        "settings_h": 545,
        "settings_w": 580,
        "settings_pad": 23,
        "settings_top": 23,
        "slider_numbers": False,
        "bold_names": False,
        "bar_buttons": {
            "play": True,
            "ready": True,
            "volume": True,
            "tracks": True,
            "chat": True,
            "room": True,
        },
    }
    values["ui"]["size"] = int(appearance.get("uiFontSize") or 13)
    values["osd"]["size"] = int(appearance.get("chatFontSize") or 17)
    values["sub"].update(size=int(appearance.get("subFontSize") or 55),
                         family=font_name(appearance.get("subFont")))
    color = hex_color(appearance.get("subColor"), "#FFFFFF")
    values["sub"].update(dark=color, light=color)
    values["panel"] = bounded_panel(appearance.get("panelWidth"))
    return _merge_dev(values, overrides or {})


def _merge_dev(base, overrides):
    for key, value in overrides.items():
        if isinstance(value, dict):
            _merge_dev(base[key], value)
        else:
            base[key] = value
    return base


def _dev_edits(before, after, saved, defaults):
    result = deepcopy(saved)
    for key, value in after.items():
        if isinstance(value, dict):
            branch = _dev_edits(before.get(key, {}), value, result.get(key, {}), defaults[key])
            if branch:
                result[key] = branch
            else:
                result.pop(key, None)
        else:
            if value != before.get(key):
                result[key] = value
            if result.get(key) == defaults[key]:
                result.pop(key, None)
    return result


def _font_families():
    cached = getattr(_font_families, "names", None)
    if cached is not None:
        return cached
    names = ["sans-serif"]
    for name in QFontDatabase.families():
        if name and name not in names:
            names.append(name)
    _font_families.names = names
    return names


def _css_family(name):
    if not name:
        return ""
    safe = str(name).replace("\\", "").replace('"', "")
    if not safe:
        return ""
    return ' font-family: "{}";'.format(safe)


def _rgba(text, percent):
    color = QColor(text)
    alpha = max(0, min(255, int(round(float(percent) / 100.0 * 255))))
    return "rgba({}, {}, {}, {})".format(color.red(), color.green(), color.blue(), alpha)


def _shown_theme(theme):
    if theme == "light":
        return "light"
    if theme == "auto":
        return "dark" if _system_dark() else "light"
    return "dark"


def bounded_panel(value):
    try:
        number = int(value)
    except (TypeError, ValueError):
        number = PANEL_WIDTH
    return max(PANEL_MIN, min(PANEL_MAX, number))


def _palette(theme, accent=None):
    if theme == "light":
        pal = {
            "bg": "#F7F4EE",
            "fg": "#1A1A1A",
            "muted": "#5C584F",
            "field": "#FFFCF7",
            "border": "#D9D3C7",
            "button": "#E7E1D6",
            "button_fg": "#1A1A1A",
            "on_fg": "#F7F4EE",
            "accent": "#7A2438",
            "bad": "#9C3B3B",
        }
    else:
        pal = {
            "bg": "#12141A",
            "fg": "#F3EFE6",
            "muted": "#9A958C",
            "field": "#1C1E26",
            "border": "#34363F",
            "button": "#2C303A",
            "button_fg": "#F3EFE6",
            "on_fg": "#F7F4EE",
            "accent": "#9A3A52",
            "bad": "#E07474",
        }
    if isinstance(accent, str) and len(accent) == 7 and accent.startswith("#"):
        pal["accent"] = accent
    return pal


def _stylesheet(theme, accent=None, paint=None):
    p = _palette(theme, accent)
    if paint:
        p.update(paint)
    return """
    QMainWindow, QDialog, QWidget#root, QWidget#stage, QWidget#panel, QWidget#bar, QWidget#chatline, QWidget#volume, QLabel {{
        background: {bg};
        color: {fg};
    }}
    QLineEdit, QTextEdit, QSpinBox, QComboBox {{
        background: {field};
        color: {fg};
        border: 1px solid {border};
        padding: 6px;
        selection-background-color: {accent};
    }}
    StepScale, TickSlider, QPushButton#swatch {{
        color: {fg};
    }}
    QComboBox QAbstractItemView {{
        background: {field};
        color: {fg};
        border: 1px solid {border};
        selection-background-color: {accent};
        selection-color: {on_fg};
        outline: 0;
    }}
    QPushButton {{
        background: {button};
        color: {button_fg};
        border: none;
        padding: 8px 14px;
    }}
    QDialog QLineEdit, QDialog QTextEdit, QDialog QSpinBox, QDialog QComboBox, QDialog QFontComboBox {{
        background: {field};
        color: {fg};
    }}
    QDialog QPushButton {{
        background: {field};
        color: {fg};
        border: 1px solid {border};
    }}
    QPushButton#swatch, QPushButton#swatch:hover, QPushButton#swatch:pressed {{
        background: transparent;
        border: none;
        padding: 0;
    }}
    QPushButton#step {{
        padding: 4px 12px;
        min-width: 28px;
    }}
    QPushButton#step:disabled {{
        background: {field};
        color: {muted};
    }}
    QPushButton#muteicon, QPushButton#muteicon:hover, QPushButton#muteicon:pressed, QPushButton#muteicon:checked {{
        background: transparent;
        border: none;
        padding: 0;
    }}
    QPushButton:checked {{
        background: {accent};
        color: {on_fg};
    }}
    QLabel#muted {{ color: {muted}; }}
    QLabel#heading {{
        font-weight: 700;
        background: transparent;
    }}
    QWidget#bar {{ border-top: 1px solid {border}; }}
    QWidget#chatline {{
        background: {field};
        border: 1px solid {border};
        border-radius: 8px;
    }}
    QWidget#chatline QLineEdit {{
        background: transparent;
        border: none;
    }}
    QWidget#panel {{ border-left: 1px solid {border}; }}
    QWidget#banner {{
        background: {field};
        border: 1px solid {border};
        border-radius: 8px;
    }}
    QWidget#banner QLabel {{ background: transparent; }}
    QPushButton#icon, QPushButton#baricon, QPushButton#panelicon {{
        padding: 0px;
        min-width: 40px;
        max-width: 40px;
        min-height: 36px;
        max-height: 36px;
    }}
    QPushButton#baricon, QPushButton#baricon:hover, QPushButton#baricon:pressed, QPushButton#baricon:checked,
    QPushButton#panelicon, QPushButton#panelicon:hover, QPushButton#panelicon:pressed, QPushButton#panelicon:checked {{
        background: transparent;
        border: none;
    }}
    QPushButton#panelicon[compact="true"] {{
        min-width: 24px;
        max-width: 24px;
        min-height: 24px;
        max-height: 24px;
    }}
    QCheckBox {{
        color: {fg};
        background: transparent;
        spacing: 8px;
    }}
    QWidget#volume {{
        background: {bg};
        border-radius: 10px;
    }}
    QSlider::groove:horizontal {{ height: 6px; background: {border}; }}
    QSlider::sub-page:horizontal {{ background: {accent}; }}
    QSlider::handle:horizontal {{
        background: {fg};
        width: 14px;
        height: 14px;
        margin: -4px 0;
        border-radius: 7px;
    }}
    QSlider#volumebar::groove:horizontal {{
        height: 3px;
        background: {border};
        border: none;
        border-radius: 2px;
    }}
    QSlider#volumebar::sub-page:horizontal {{
        background: {accent};
        border-radius: 2px;
    }}
    QSlider#volumebar::add-page:horizontal {{
        background: transparent;
    }}
    QSlider#volumebar::handle:horizontal {{
        background: {fg};
        width: 12px;
        height: 12px;
        margin: -5px 0;
        border-radius: 6px;
    }}
    QSlider#volumebar::groove:vertical {{
        width: 3px;
        background: {border};
        border: none;
        border-radius: 2px;
    }}
    QSlider#volumebar::sub-page:vertical {{
        background: transparent;
    }}
    QSlider#volumebar::add-page:vertical {{
        background: {accent};
        border-radius: 2px;
    }}
    QSlider#volumebar::handle:vertical {{
        background: {fg};
        width: 12px;
        height: 12px;
        margin: 0 -5px;
        border-radius: 6px;
    }}
    QWidget#volume, QWidget#volumepop, QWidget#trackpop {{
        background: {bg};
        border-radius: 10px;
    }}
    QWidget#volumepop QLabel, QWidget#trackpop QLabel {{
        background: transparent;
    }}
    QPushButton#trackrow {{
        background: transparent;
        color: {fg};
        border: none;
        border-radius: 6px;
        padding: 4px 10px;
        text-align: left;
    }}
    QPushButton#trackrow:checked {{
        background: {accent};
        color: {on_fg};
    }}
    QTabWidget::pane {{
        border: 1px solid {border};
        background: {bg};
    }}
    QWidget#settingshost, QWidget#settingspage, QScrollArea#settingscroll, QScrollArea#settingscroll > QWidget {{
        background: {bg};
        border: none;
    }}
    QTabBar::tab, QPushButton#devtab {{
        background: {field};
        color: {fg};
        padding: 2px 12px;
        margin: 0px;
        border: 1px solid {border};
    }}
    QTabBar::tab:selected, QPushButton#devtab:checked {{
        background: {accent};
        color: {on_fg};
    }}
    QListWidget {{
        background: {field};
        color: {fg};
        border: 1px solid {border};
        border-radius: 8px;
    }}
    QListWidget::item {{
        padding: 4px 6px;
        background: transparent;
    }}
    QTextEdit#roomchat {{
        background: {field};
        color: {fg};
        border: 1px solid {border};
        border-radius: 8px;
    }}
    QScrollBar#edgescroll:vertical {{
        background: transparent;
        width: 3px;
        margin: 0px;
    }}
    QScrollBar#edgescroll:horizontal {{
        background: transparent;
        height: 3px;
        margin: 0px;
    }}
    QScrollBar#edgescroll::handle:vertical {{
        background: {muted};
        min-height: 18px;
        border-radius: 1px;
    }}
    QScrollBar#edgescroll::handle:horizontal {{
        background: {muted};
        min-width: 18px;
        border-radius: 1px;
    }}
    QScrollBar#edgescroll::add-line:vertical, QScrollBar#edgescroll::sub-line:vertical,
    QScrollBar#edgescroll::add-line:horizontal, QScrollBar#edgescroll::sub-line:horizontal {{
        height: 0px;
        width: 0px;
        background: none;
    }}
    QScrollBar#edgescroll::add-page:vertical, QScrollBar#edgescroll::sub-page:vertical,
    QScrollBar#edgescroll::add-page:horizontal, QScrollBar#edgescroll::sub-page:horizontal {{
        background: none;
    }}
    QScrollArea#userfiles {{
        background: transparent;
        border: none;
    }}
    QScrollArea#userfiles QWidget {{
        background: transparent;
    }}
    QWidget#usersbox {{
        background: {field};
        border: 1px solid {border};
        border-radius: 8px;
    }}
    """.format(**p)


def _clock(seconds):
    seconds = int(seconds or 0)
    if seconds < 0:
        seconds = 0
    hours, rest = divmod(seconds, 3600)
    minutes, secs = divmod(rest, 60)
    if hours:
        return "{}:{:02d}:{:02d}".format(hours, minutes, secs)
    return "{}:{:02d}".format(minutes, secs)


def _megabytes(size):
    try:
        value = float(size)
    except (TypeError, ValueError):
        return ""
    if value <= 0:
        return ""
    return "{} MB".format(int(round(value / 1048576.0)))


def _ass_escape(text):
    return (
        str(text)
        .replace("\\", "\\\\")
        .replace("{", "\\{")
        .replace("}", "\\}")
        .replace("\n", " ")
    )


def _bgr(hex_color):
    color = str(hex_color or "#F4F1EA").lstrip("#")
    if len(color) != 6:
        color = "F4F1EA"
    return color[4:6] + color[2:4] + color[0:2]


def _natural(text):
    parts = re.split(r"(\d+)", str(text).lower())
    key = []
    for part in parts:
        if part.isdecimal():
            key.append((0, int(part)))
        elif part:
            key.append((1, part))
    return key


def _chunks(word, metrics, width):
    if metrics.horizontalAdvance(word) <= width:
        return [word]
    pieces = []
    buf = ""
    for char in word:
        trial = buf + char
        if buf and metrics.horizontalAdvance(trial) > width:
            pieces.append(buf)
            buf = char
        else:
            buf = trial
    if buf:
        pieces.append(buf)
    return pieces or [word]


def _wrap_plain(text, metrics, first_width, width):
    words = str(text).split()
    if not words:
        return [""]
    lines = []
    current = ""
    limit = first_width
    for word in words:
        for piece in _chunks(word, metrics, width):
            trial = piece if not current else current + " " + piece
            if current and metrics.horizontalAdvance(trial) > limit:
                lines.append(current)
                current = piece
                limit = width
            else:
                current = trial
    if current:
        lines.append(current)
    return lines


def _round_box(width, height, radius):
    radius = int(min(radius, width / 2, height / 2))
    if radius < 2:
        return "m 0 0 l {w} 0 {w} {h} 0 {h}".format(w=width, h=height)
    curve = radius * 0.5522847498
    return " ".join([
        "m {r} 0".format(r=_n(radius)),
        "l {x} 0".format(x=_n(width - radius)),
        "b {c1} 0 {w} {c2} {w} {r}".format(
            c1=_n(width - radius + curve), w=_n(width), c2=_n(curve), r=_n(radius)
        ),
        "l {w} {y}".format(w=_n(width), y=_n(height - radius)),
        "b {w} {c1} {c2} {h} {x} {h}".format(
            w=_n(width), c1=_n(height - radius + curve), c2=_n(width - radius + curve),
            h=_n(height), x=_n(width - radius),
        ),
        "l {x} {h}".format(x=_n(radius), h=_n(height)),
        "b {c1} {h} 0 {c2} 0 {y}".format(
            c1=_n(radius - curve), h=_n(height), c2=_n(height - radius + curve), y=_n(height - radius),
        ),
        "l 0 {y}".format(y=_n(radius)),
        "b 0 {c1} {c2} 0 {r} 0".format(c1=_n(radius - curve), c2=_n(curve), r=_n(radius)),
    ])


def _n(value):
    return str(int(round(value)))


_TIME = r"\d+:\d+(?::\d+)?"
_PLAYING_LINE = re.compile(r"^(.+?) is playing '(.+?)' \([^)]*\)(?: in room: '.*')?$")


def _ease(done):
    return done * done * (3 - 2 * done)


def _slide_x(now, born, leave, target, edge):
    """0 is off the right edge. 1 is the resting place."""
    if leave is None:
        done = min(1.0, max(0.0, (now - born) / SLIDE))
    else:
        done = 1.0 - min(1.0, max(0.0, (now - leave) / SLIDE))
    done = _ease(done)
    return int(round(edge + (target - edge) * done))


def _hidden_line(text):
    low = str(text).lower()
    return "persistent rooms" in low or "not a known media directory" in low


def _startup_line(text):
    return (
        text.startswith("Attempting to connect to ")
        or text.startswith("Attempting secure connection")
        or text.startswith("Successfully reached ")
    )


def _status_spans(text):
    text = " ".join(str(text).split())
    rules = (
        (r"^(.+?) paused at (" + _TIME + r")$", lambda m: (
            ("nick", m.group(1)),
            ("text", ": "),
            ("mark", "pause"),
            ("text", " " + tr(59) + " " + m.group(2)),
        )),
        (r"^(.+?) unpaused$", lambda m: (
            ("nick", m.group(1)),
            ("text", ": "),
            ("mark", "play"),
            ("text", " " + tr(61)),
        )),
        (r"^(.+?) jumped from (" + _TIME + r") to (" + _TIME + r")$", lambda m: (
            ("nick", m.group(1)),
            ("text", ": " + m.group(2) + " "),
            ("mark", "jump"),
            ("text", " " + m.group(3)),
        )),
        (r"^Rewinded due to time difference with (.+)$", lambda m: (
            ("nick", m.group(1)),
            ("text", ": "),
            ("mark", "back"),
        )),
        (r"^Fast-forwarded due to time difference with (.+)$", lambda m: (
            ("nick", m.group(1)),
            ("text", ": "),
            ("mark", "forward"),
        )),
        (r"^Slowing down due to time difference with (.+)$", lambda m: (
            ("nick", m.group(1)),
            ("text", ": "),
            ("mark", "down"),
        )),
        (r"^Reverting speed back to normal$", lambda m: (
            ("text", "1× " + tr(60)),
        )),
        (_PLAYING_LINE, lambda m: (
            ("nick", m.group(1)),
            ("text", ": "),
            ("mark", "play"),
            ("text", " " + tr(61) + " " + m.group(2)),
        )),
    )
    for pattern, build in rules:
        found = re.match(pattern, text)
        if found:
            return [{"k": kind, "v": value} for kind, value in build(found)]
    return None


def _spans_html(spans, me, mine, other, bad="#E07474"):
    bits = []
    for span in spans:
        safe = html.escape(span["v"], quote=False).replace("\n", "<br>")
        if span["k"] == "nick":
            color = mine if span["v"] == me else other
            bits.append('<span style="color: {}; font-weight: 700;">{}</span>'.format(color, safe))
        elif span["k"] == "leave":
            bits.append('<span style="color: {};">{}</span>'.format(bad, safe))
        elif span["k"] == "mark":
            glyph = html.escape(_MARK_GLYPH.get(span["v"], ""), quote=False)
            style = "font-size: 1em; font-weight: 700;" if span["v"] == "pause" else "font-size: 0.5em;"
            bits.append('<span style="{} vertical-align: middle;">{}</span>'.format(style, glyph))
        else:
            bits.append(safe)
    return "".join(bits)


_MARK_GLYPH = {
    "play": "▶",
    "pause": "❚❚",
    "back": "◀◀",
    "forward": "▶▶",
    "down": "↓",
    "jump": "→",
}


def _mark_width(kind, xh):
    if kind == "pause":
        return max(8, int(round(xh * 1.2)))
    if kind in ("back", "forward"):
        return max(8, int(round(xh * 1.45)))
    if kind == "jump":
        return max(8, int(round(xh * 1.15)))
    return max(6, int(round(xh * 0.9)))


def _piece_width(piece, metrics):
    if piece["k"] == "mark":
        return _mark_width(piece["v"], max(1, metrics.xHeight()))
    return metrics.horizontalAdvance(piece["v"])


def _toast_lines(spans, metrics, width):
    words = []
    for span in spans:
        if span["k"] == "mark":
            words.append(span)
            continue
        for part in re.split(r"(\s+)", span["v"]):
            if part:
                words.append({"k": span["k"], "v": part})
    if not words:
        return [[{"k": "text", "v": ""}]]
    if sum(_piece_width(word, metrics) for word in words) <= width:
        return [words]
    lines = []
    current = []
    used = 0
    for word in words:
        wide = _piece_width(word, metrics)
        if current and used + wide > width and word["v"].strip():
            lines.append(current)
            current = []
            used = 0
        current.append(word)
        used += wide
    if current:
        lines.append(current)
    return lines or [[{"k": "text", "v": ""}]]


def _paint_mark(painter, kind, band, color):
    painter.save()
    painter.setPen(Qt.PenStyle.NoPen)
    painter.setBrush(QColor(color))
    x = band.x()
    y = band.y()
    w = band.width()
    h = band.height()
    if kind == "pause":
        gap = max(2.0, h * 0.22)
        bar = max(2.0, (w - gap) / 2)
        radius = max(0.6, h * 0.12)
        painter.drawRoundedRect(QRectF(x, y, bar, h), radius, radius)
        painter.drawRoundedRect(QRectF(x + bar + gap, y, bar, h), radius, radius)
    elif kind == "back":
        step = w / 2
        for index in (0, 1):
            left = x + index * step
            path = QPainterPath()
            path.moveTo(left + step * 0.85, y)
            path.lineTo(left, y + h / 2)
            path.lineTo(left + step * 0.85, y + h)
            path.closeSubpath()
            painter.drawPath(path)
    elif kind == "forward":
        step = w / 2
        for index in (0, 1):
            left = x + index * step
            path = QPainterPath()
            path.moveTo(left, y)
            path.lineTo(left + step * 0.85, y + h / 2)
            path.lineTo(left, y + h)
            path.closeSubpath()
            painter.drawPath(path)
    elif kind == "down":
        path = QPainterPath()
        path.moveTo(x, y)
        path.lineTo(x + w, y)
        path.lineTo(x + w / 2, y + h)
        path.closeSubpath()
        painter.drawPath(path)
    elif kind == "jump":
        mid = y + h / 2
        pen = QPen(QColor(color), max(1.4, h * 0.16))
        pen.setCapStyle(Qt.PenCapStyle.RoundCap)
        painter.setPen(pen)
        painter.drawLine(QPointF(x, mid), QPointF(x + w * 0.55, mid))
        painter.setPen(Qt.PenStyle.NoPen)
        path = QPainterPath()
        path.moveTo(x + w, mid)
        path.lineTo(x + w * 0.42, y)
        path.lineTo(x + w * 0.42, y + h)
        path.closeSubpath()
        painter.drawPath(path)
    else:
        path = QPainterPath()
        path.moveTo(x, y)
        path.lineTo(x, y + h)
        path.lineTo(x + w, y + h / 2)
        path.closeSubpath()
        painter.drawPath(path)
    painter.restore()


def _proxy_url(proxy_mgr):
    if proxy_mgr is None:
        return ""
    if hasattr(proxy_mgr, "effective_url"):
        return proxy_mgr.effective_url()
    return proxy_mgr.active_url()


class NoticeBoard(QWidget):
    """Room notes drawn into the video frame. The timer redraws that frame while a toast moves."""

    def __init__(self, parent):
        super().__init__(parent)
        self.setObjectName("notices")
        self.hide()
        self.font_px = 18
        self.page = _palette("dark")
        self.me = ""
        self.mine = "#9A3A52"
        self.other = "#1F6A8A"
        self.notices = []
        self.ready = []
        self.plate_alpha = 232
        self.ready_on = "#3EAD62"
        self.ready_off = "#C4453C"
        self.toasts = []
        self.repaint_frame = None
        self.bar_h = BAR_HEIGHT
        self.force = None
        self.repeat = 0
        self._repeat_key = None
        self._repeat_image = None
        self._last_render_key = None
        self._timer = QTimer(self)
        self._timer.setInterval(16)
        self._timer.timeout.connect(self._tick)

    def show_state(self, font_px, page, me, mine, other, notices, ready, toasts):
        key = (
            font_px,
            tuple(sorted(page.items())) if isinstance(page, dict) else page,
            me,
            mine,
            other,
            tuple(notices),
            tuple((person.get("name"), bool(person.get("ready"))) for person in ready),
            tuple((id(item), item.get("fresh", item.get("born")), item.get("leave")) for item in toasts),
            tuple(sorted(self.force.items())) if isinstance(self.force, dict) else self.force,
            self.repeat,
            self.bar_h,
        )
        if key == self._last_render_key and not self._moving(time.monotonic()):
            return
        self._last_render_key = key
        self.font_px = font_px
        self.page = page
        self.me = me
        self.mine = mine
        self.other = other
        self.notices = notices
        self.ready = ready
        self.toasts = toasts
        self._tick()

    def _moving(self, now):
        for item in self.toasts:
            leave = item.get("leave")
            if leave is not None or now - item["born"] < SLIDE:
                return True
        return False

    def _tick(self):
        now = time.monotonic()
        if self._moving(now):
            if not self._timer.isActive():
                self._timer.start()
        elif self._timer.isActive():
            self._timer.stop()
        if self.repaint_frame is not None:
            self.repaint_frame()

    def paint_on(self, painter, width, height):
        painter.setRenderHint(QPainter.RenderHint.Antialiasing, True)
        painter.setRenderHint(QPainter.RenderHint.TextAntialiasing, True)
        font = QFont(self.font())
        forced = self.force or {}
        if forced.get("family"):
            font.setFamily(forced["family"])
        font.setBold(bool(forced.get("bold")))
        font.setPointSize(max(1, int(self.font_px)))
        painter.setFont(font)
        metrics = QFontMetrics(font)
        row_h = metrics.height()
        xh = max(4, metrics.xHeight())
        pad = 8
        width = max(1, width)
        now = time.monotonic()
        y = 16
        left_w = 0
        if self.repeat:
            self._paint_repeat(painter, 16, y)
            y += 56
            left_w = 64
        if self.notices:
            text_w = max(metrics.horizontalAdvance(line) for line in self.notices)
            box_w = text_w + pad * 2
            box_h = pad * 2 + len(self.notices) * row_h
            self._box(painter, 16, y, box_w, box_h)
            painter.setPen(QColor(self.page["fg"]))
            for index, line in enumerate(self.notices):
                baseline = y + pad + index * row_h + metrics.ascent()
                painter.drawText(16 + pad, baseline, line)
            y += box_h + 8
            left_w = max(left_w, 16 + box_w)
        if self.ready:
            name_w = max(metrics.horizontalAdvance(person["name"]) for person in self.ready)
            dot = max(8, xh)
            box_w = pad * 2 + name_w + 10 + dot
            box_h = pad * 2 + len(self.ready) * row_h
            self._box(painter, 16, y, box_w, box_h)
            for index, person in enumerate(self.ready):
                top = y + pad + index * row_h
                baseline = top + metrics.ascent()
                ink = self.mine if person["name"] == self.me else self.other
                painter.setPen(QColor(ink))
                painter.drawText(16 + pad, baseline, person["name"])
                painter.setPen(Qt.PenStyle.NoPen)
                painter.setBrush(QColor(self.ready_on if person["ready"] else self.ready_off))
                cy = top + (row_h - dot) / 2
                painter.drawEllipse(QRectF(16 + pad + name_w + 10, cy, dot, dot))
            left_w = max(left_w, 16 + box_w)
        room = max(120, width - left_w - 32)
        floor = max(24, height - self.bar_h - 8)
        y = 16
        for item in self.toasts:
            lines = _toast_lines(item["spans"], metrics, room)
            widest = 0
            for line in lines:
                widest = max(widest, sum(_piece_width(piece, metrics) for piece in line))
            box_w = min(room + pad * 2, widest + pad * 2)
            box_h = pad * 2 + max(1, len(lines)) * row_h
            if y + box_h > floor:
                break
            target = max(8, width - 8 - box_w)
            draw_x = _slide_x(now, item["born"], item.get("leave"), target, width)
            self._box(painter, draw_x, y, box_w, box_h)
            text_y = y + pad
            for line in lines:
                baseline = text_y + metrics.ascent()
                band_top = baseline - xh
                cursor = draw_x + pad
                for piece in line:
                    if piece["k"] == "mark":
                        wide = _mark_width(piece["v"], xh)
                        ink = self.page["fg"]
                        _paint_mark(painter, piece["v"], QRectF(cursor, band_top, wide, xh), ink)
                        cursor += wide
                        continue
                    ink = self.mine if piece["k"] == "nick" and piece["v"] == self.me else self.page["fg"]
                    if piece["k"] == "nick" and piece["v"] != self.me:
                        ink = self.other
                    painter.setPen(QColor(ink))
                    painter.drawText(cursor, baseline, piece["v"])
                    cursor += metrics.horizontalAdvance(piece["v"])
                text_y += row_h
            y += box_h + 6

    def _paint_repeat(self, target, x, y):
        size = max(1, round(48 * target.device().devicePixelRatioF()))
        key = (self.repeat, self.page["accent"], self.page["border"], self.font().key(), size)
        if key != self._repeat_key:
            image = QImage(size * 4, size * 4, QImage.Format.Format_ARGB32_Premultiplied)
            image.fill(Qt.GlobalColor.transparent)
            painter = QPainter(image)
            painter.setRenderHint(QPainter.RenderHint.Antialiasing, True)
            painter.setRenderHint(QPainter.RenderHint.TextAntialiasing, True)
            painter.scale(size * 4 / 48, size * 4 / 48)
            painter.translate(24, 24)
            painter.setPen(QPen(QColor(self.page["border"]), 1, Qt.PenStyle.SolidLine,
                                Qt.PenCapStyle.RoundCap, Qt.PenJoinStyle.RoundJoin))
            painter.setBrush(QColor(self.page["accent"]))
            arrow = QPainterPath()
            arrow.arcMoveTo(QRectF(-18, -18, 36, 36), 155)
            arrow.arcTo(QRectF(-18, -18, 36, 36), 155, -130)
            for radius, angle in ((23, 25), (15.5, -10), (8, 25), (13, 25)):
                radians = math.radians(angle)
                arrow.lineTo(radius * math.cos(radians), -radius * math.sin(radians))
            arrow.arcTo(QRectF(-13, -13, 26, 26), 25, 130)
            arrow.closeSubpath()
            painter.drawPath(arrow)
            painter.rotate(180)
            painter.drawPath(arrow)
            painter.rotate(180)
            if self.repeat == 1:
                font = QFont(self.font())
                font.setPixelSize(18)
                font.setBold(True)
                digit = QPainterPath()
                digit.addText(0, 0, font, "1")
                center = digit.boundingRect().center()
                digit.translate(-center.x(), -center.y())
                painter.drawPath(digit)
            painter.end()
            self._repeat_image = image.scaled(size, size, Qt.AspectRatioMode.IgnoreAspectRatio,
                                              Qt.TransformationMode.SmoothTransformation)
            self._repeat_key = key
        target.drawImage(QRectF(x, y, 48, 48), self._repeat_image)

    def _box(self, painter, x, y, w, h):
        painter.setPen(Qt.PenStyle.NoPen)
        color = QColor(self.page["bg"])
        color.setAlpha(self.plate_alpha)
        painter.setBrush(color)
        painter.drawRoundedRect(QRectF(x, y, w, h), 8, 8)


class ClickBox(QWidget):
    clicked = Signal()

    def mouseReleaseEvent(self, event):
        inside = self.rect().contains(event.position().toPoint())
        if event.button() == Qt.MouseButton.LeftButton and inside:
            self.clicked.emit()
        super().mouseReleaseEvent(event)


class FileDelegate(QStyledItemDelegate):
    """The first row, when it is the current file, follows the list's top corners."""

    def paint(self, painter, option, index):
        painter.save()
        painter.setRenderHint(QPainter.RenderHint.Antialiasing, True)
        painter.setPen(Qt.PenStyle.NoPen)
        color = _role_color(index.data(Qt.ItemDataRole.BackgroundRole))
        if color is not None and color.alpha() > 0:
            if index.row() == 0:
                painter.fillPath(_top_round(option.rect, 8), color)
            else:
                painter.fillRect(option.rect, color)
        ink = _role_color(index.data(Qt.ItemDataRole.ForegroundRole))
        if ink is None:
            ink = option.palette.color(QPalette.ColorRole.Text)
        painter.setPen(ink)
        host = option.widget
        painter.setFont(host.font() if host is not None else option.font)
        painter.drawText(
            option.rect.adjusted(6, 0, -6, 0),
            Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignLeft,
            index.data() or "",
        )
        painter.restore()


def _role_color(value):
    if isinstance(value, QColor):
        return value
    if isinstance(value, QBrush):
        return value.color()
    return None


def _top_round(rect, radius):
    box = QPainterPath()
    left = rect.left()
    top = rect.top()
    right = rect.right() + 1
    bottom = rect.bottom() + 1
    curve = min(radius, (right - left) / 2, bottom - top)
    box.moveTo(left, bottom)
    box.lineTo(left, top + curve)
    box.arcTo(left, top, curve * 2, curve * 2, 180, -90)
    box.lineTo(right - curve, top)
    box.arcTo(right - curve * 2, top, curve * 2, curve * 2, 90, -90)
    box.lineTo(right, bottom)
    box.closeSubpath()
    return box


class FileList(QListWidget):
    """The episode list. A left click plays a row. A drag reorders it. A right click removes it."""

    removed = Signal(str)
    chosen = Signal(str)
    moved = Signal(str, int)

    def __init__(self):
        super().__init__()
        self.setSelectionMode(QListWidget.SelectionMode.NoSelection)
        self.setVerticalScrollMode(QAbstractItemView.ScrollMode.ScrollPerItem)
        self.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.setItemDelegate(FileDelegate(self))
        self._press_path = None
        self._press_pos = None
        self._dragging = False
        self._drop_row = -1
        self._line = QWidget(self.viewport())
        self._line.setFixedHeight(2)
        self._line.hide()
        self.set_mark("#F4F1EA", "#34363F")

    def set_mark(self, color, border):
        self._line.setStyleSheet("background: {}; border: none;".format(color))
        self._border = QColor(border)
        self.viewport().update()

    def paintEvent(self, event):
        super().paintEvent(event)
        painter = QPainter(self.viewport())
        painter.setPen(QPen(self._border, 1))
        for index in range(max(3, self.count()) - 1):
            if index < self.count():
                y = self.visualItemRect(self.item(index)).bottom()
            else:
                y = (index + 1) * max(24, QFontMetrics(self.font()).height() + 12) - 1
            painter.drawLine(6, y, self.viewport().width() - 6, y)
        painter.end()

    def mousePressEvent(self, event):
        item = self.itemAt(event.position().toPoint())
        path = item.data(Qt.ItemDataRole.UserRole) if item is not None else ""
        if item is not None and event.button() == Qt.MouseButton.RightButton:
            self.removed.emit(path or "")
            event.accept()
            return
        if item is not None and event.button() == Qt.MouseButton.LeftButton and path:
            self._press_path = path
            self._press_pos = event.position()
            self._dragging = False
            event.accept()
            return
        super().mousePressEvent(event)

    def mouseMoveEvent(self, event):
        if self._press_path is None or not (event.buttons() & Qt.MouseButton.LeftButton):
            super().mouseMoveEvent(event)
            return
        moved = (event.position() - self._press_pos).manhattanLength()
        if not self._dragging and moved < 8:
            return
        self._dragging = True
        self._drop_row = self._row_at(event.position().y())
        self._show_line()
        event.accept()

    def mouseReleaseEvent(self, event):
        path = self._press_path
        dragging = self._dragging
        dest = self._drop_row
        self._press_path = None
        self._dragging = False
        self._drop_row = -1
        self._line.hide()
        if path is None:
            super().mouseReleaseEvent(event)
            return
        if dragging:
            self.moved.emit(path, dest)
        elif path and event.button() == Qt.MouseButton.LeftButton:
            self.chosen.emit(path)
        event.accept()

    def _row_at(self, y):
        count = self.count()
        for index in range(count):
            rect = self.visualItemRect(self.item(index))
            if y < rect.center().y():
                return index
        return count

    def _show_line(self):
        count = self.count()
        if count <= 0 or self._drop_row < 0:
            self._line.hide()
            return
        if self._drop_row >= count:
            y = self.visualItemRect(self.item(count - 1)).bottom()
        else:
            y = self.visualItemRect(self.item(self._drop_row)).top()
        self._line.setGeometry(6, max(0, int(y) - 1), max(1, self.viewport().width() - 12), 2)
        self._line.show()
        self._line.raise_()


class ColumnLines(QWidget):
    """Lines over the user list. Mouse clicks pass through."""

    def __init__(self, parent):
        super().__init__(parent)
        self.setAttribute(Qt.WidgetAttribute.WA_TransparentForMouseEvents, True)
        self.setAttribute(Qt.WidgetAttribute.WA_NoSystemBackground, True)
        self.setAttribute(Qt.WidgetAttribute.WA_TranslucentBackground, True)
        self.rows = 0
        self.row_h = 0
        self.top = 0
        self.split_x = 0
        self.split2_x = 0
        self.color = QColor("#34363F")

    def paintEvent(self, event):
        if self.row_h <= 0:
            return
        painter = QPainter(self)
        painter.setPen(QPen(self.color, 1))
        bottom = self.height() - self.top
        if self.split_x:
            painter.drawLine(self.split_x, self.top, self.split_x, bottom)
        if self.split2_x:
            painter.drawLine(self.split2_x, self.top, self.split2_x, bottom)
        for index in range(1, self.rows):
            y = self.top + index * self.row_h
            painter.drawLine(8, y, self.width() - 8, y)
        painter.end()


class EdgeScroll(QScrollBar):
    """A thin bar that sits just outside a field and hides after a second."""

    def __init__(self, orientation, parent):
        super().__init__(orientation, parent)
        self.setObjectName("edgescroll")
        self.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self._native = None
        self._timer = QTimer(self)
        self._timer.setInterval(200)
        self._timer.timeout.connect(self._tick)
        self._until = 0
        self.hide()
        self.sliderMoved.connect(self.bump)
        self.actionTriggered.connect(self._page_action)

    def attach(self, native):
        self._native = native
        native.setProperty("edge-scroll", True)
        native.rangeChanged.connect(self.sync)
        native.valueChanged.connect(self._from_native)
        self.valueChanged.connect(self._from_self)
        self.sync()

    def sync(self, *_args):
        native = self._native
        if native is None or not isValid(native):
            return
        self.blockSignals(True)
        self.setMinimum(native.minimum())
        self.setMaximum(native.maximum())
        # Cap the visual thumb; page clicks still use the native viewport size.
        length = self.height() if self.orientation() == Qt.Orientation.Vertical else self.width()
        cap = min(64, max(18, length // 4))
        span = native.maximum() - native.minimum()
        self.setPageStep(min(native.pageStep(), max(1, span * cap // max(1, length - cap))))
        self.setSingleStep(max(1, native.singleStep()))
        self.setValue(native.value())
        self.blockSignals(False)
        if self.maximum() <= self.minimum():
            self.hide()

    def resizeEvent(self, event):
        super().resizeEvent(event)
        self.sync()

    def _page_action(self, action):
        if action in (self.SliderAction.SliderPageStepAdd.value, self.SliderAction.SliderPageStepSub.value):
            self._native.triggerAction(self.SliderAction(action))
            self.setSliderPosition(self._native.value())

    def _from_native(self, value):
        if self.value() != value:
            self.blockSignals(True)
            self.setValue(value)
            self.blockSignals(False)

    def _from_self(self, value):
        native = self._native
        if native is not None and native.value() != value:
            native.setValue(value)

    def bump(self, *_args):
        if self.maximum() <= self.minimum():
            self.hide()
            return
        self._until = time.monotonic() + 1.0
        self.show()
        self.raise_()
        if not self._timer.isActive():
            self._timer.start()

    def _tick(self):
        if time.monotonic() >= self._until:
            self.hide()
            self._timer.stop()


class ScrollEdges(QObject):
    """Use the chat's external bars for every current and future scroll area."""

    def __init__(self, app):
        super().__init__(app)
        self._areas = {}
        self._placing = False
        app.installEventFilter(self)

    def eventFilter(self, watched, event):
        kind = event.type()
        if kind == QEvent.Type.Show and isinstance(watched, QAbstractScrollArea) and watched not in self._areas:
            bars = []
            for orientation, native in ((Qt.Orientation.Vertical, watched.verticalScrollBar()),
                                        (Qt.Orientation.Horizontal, watched.horizontalScrollBar())):
                if native.property("edge-scroll"):
                    continue
                bar = EdgeScroll(orientation, watched.parentWidget() or watched)
                bar.attach(native)
                native.valueChanged.connect(bar.bump)
                bars.append(bar)
            self._areas[watched] = bars
            watched.setVerticalScrollBarPolicy(Qt.ScrollBarPolicy.ScrollBarAlwaysOff)
            watched.setHorizontalScrollBarPolicy(Qt.ScrollBarPolicy.ScrollBarAlwaysOff)
            watched.destroyed.connect(lambda: self._forget(watched))
        if kind in (QEvent.Type.Show, QEvent.Type.Hide, QEvent.Type.Resize, QEvent.Type.Move,
                    QEvent.Type.ZOrderChange):
            for area, bars in list(self._areas.items()):
                if isValid(area) and (watched is area or isinstance(watched, QWidget) and watched.isAncestorOf(area)):
                    self._place(area, bars)
        elif kind == QEvent.Type.Wheel:
            for area, bars in self._areas.items():
                if watched is area or watched is area.viewport():
                    for bar in bars:
                        bar.bump()
        return False

    def _place(self, area, bars):
        if self._placing:
            return
        self._placing = True
        try:
            self._position(area, bars)
        finally:
            self._placing = False

    def _position(self, area, bars):
        for bar in bars:
            if not isValid(bar):
                continue
            if not area.isVisible():
                bar.hide()
                continue
            bar.sync()
            point = area.mapTo(bar.parentWidget(), QPoint(0, 0))
            if bar.orientation() == Qt.Orientation.Vertical:
                bar.setGeometry(min(point.x() + area.width() + 1, bar.parentWidget().width() - 3),
                                point.y() + 6, 3, max(12, area.height() - 12))
            else:
                bar.setGeometry(point.x() + 8,
                                min(point.y() + area.height() + 1, bar.parentWidget().height() - 3),
                                max(12, area.width() - 16), 3)
            if bar.isVisible():
                bar.raise_()

    def _forget(self, area):
        for bar in self._areas.pop(area, []):
            if isValid(bar):
                bar.deleteLater()


class UserTable(QWidget):
    """Nicks stay put. File names sit in the wider column and scroll sideways."""

    wheeled = Signal()

    def __init__(self):
        super().__init__()
        self.setObjectName("usersbox")
        self.setAttribute(Qt.WidgetAttribute.WA_StyledBackground, True)
        self._full_names = []
        row = QHBoxLayout(self)
        row.setContentsMargins(8, 6, 8, 6)
        row.setSpacing(8)
        self.names = QWidget()
        self.names_col = QVBoxLayout(self.names)
        self.names_col.setContentsMargins(0, 0, 0, 0)
        self.names_col.setSpacing(0)
        self.names_col.setAlignment(Qt.AlignmentFlag.AlignTop)
        self.files_scroll = QScrollArea()
        self.files_scroll.setObjectName("userfiles")
        self.files_scroll.setFrameShape(QFrame.Shape.NoFrame)
        self.files_scroll.setWidgetResizable(False)
        self.files_scroll.setHorizontalScrollBarPolicy(Qt.ScrollBarPolicy.ScrollBarAlwaysOff)
        self.files_scroll.setVerticalScrollBarPolicy(Qt.ScrollBarPolicy.ScrollBarAlwaysOff)
        self.files_host = QWidget()
        self.files_col = QVBoxLayout(self.files_host)
        self.files_col.setContentsMargins(0, 0, 0, 0)
        self.files_col.setSpacing(0)
        self.files_col.setAlignment(Qt.AlignmentFlag.AlignTop)
        self.files_scroll.viewport().setAutoFillBackground(False)
        self.files_scroll.setWidget(self.files_host)
        self.files_scroll.viewport().installEventFilter(self)
        self.names.setAttribute(Qt.WidgetAttribute.WA_TranslucentBackground, True)
        self.names.installEventFilter(self)
        self.sizes = QWidget()
        self.sizes_col = QVBoxLayout(self.sizes)
        self.sizes_col.setContentsMargins(0, 0, 0, 0)
        self.sizes_col.setSpacing(0)
        self.sizes_col.setAlignment(Qt.AlignmentFlag.AlignTop)
        self.sizes.setAttribute(Qt.WidgetAttribute.WA_TranslucentBackground, True)
        row.addWidget(self.names, 4)
        row.addWidget(self.files_scroll, 11)
        row.addWidget(self.sizes, 0)
        self._row_h = 0
        self._size_width = 0
        self._line = QColor("#34363F")
        self._lines = ColumnLines(self)
        self._text_css = ""

    def set_people(self, people, me, mine, other, line):
        self._clear(self.names_col)
        self._clear(self.files_col)
        self._clear(self.sizes_col)
        self._full_names = []
        metrics = QFontMetrics(self.font())
        row_h = metrics.height() + 8
        self._row_h = row_h
        self._line = QColor(line)
        margins = self.layout().contentsMargins()
        self.names.show()
        self.files_scroll.show()
        widest = 1
        bold = QFont(self.font())
        bold.setBold(True)
        for person in people:
            name = person["name"]
            self._full_names.append(name)
            nick = QLabel(name)
            nick.setWordWrap(False)
            nick.setFixedHeight(row_h)
            nick.setFont(bold)
            nick.setAlignment(Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignLeft)
            nick.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Fixed)
            color = mine if name == me else other
            nick.setStyleSheet(
                "color: {}; background: transparent; font-weight: 700;{}".format(
                    color,
                    " font-size: {};".format(self._text_css) if self._text_css else "",
                )
            )
            self.names_col.addWidget(nick)
            filename = person.get("title") or person.get("file") or ""
            label = QLabel(filename)
            label.setTextFormat(Qt.TextFormat.PlainText)
            label.setWordWrap(False)
            label.setFixedHeight(row_h)
            label.setAlignment(Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignLeft)
            label.setStyleSheet(
                "background: transparent;{}".format(
                    " font-size: {};".format(self._text_css) if self._text_css else ""
                )
            )
            wide = max(1, metrics.horizontalAdvance(filename) + 8)
            label.setFixedWidth(wide)
            widest = max(widest, wide)
            self.files_col.addWidget(label)
            if person.get("youtube"):
                height = person.get("height")
                size = QLabel("{}p".format(height) if height else "—")
            else:
                size = QLabel(_megabytes(person.get("size")))
            size.setWordWrap(False)
            size.setFixedHeight(row_h)
            size.setAlignment(Qt.AlignmentFlag.AlignVCenter | Qt.AlignmentFlag.AlignRight)
            size.setStyleSheet(
                "background: transparent;{}".format(
                    " font-size: {};".format(self._text_css) if self._text_css else ""
                )
            )
            self.sizes_col.addWidget(size)
        count = len(people)
        rows = max(2, count)
        content_h = rows * row_h
        self.files_host.setFixedSize(widest, content_h)
        self._size_width = max(metrics.horizontalAdvance("0000 MB") + 8, self.sizes.minimumSizeHint().width())
        self.sizes.setMinimumWidth(round(self._size_width * 0.85))
        self.setFixedHeight(content_h + margins.top() + margins.bottom())
        self._elide_names()
        self._place_lines()

    def eventFilter(self, watched, event):
        if event.type() == QEvent.Type.Wheel and watched in (self.names, self.files_scroll.viewport()):
            self._scroll_files(event)
            return True
        return super().eventFilter(watched, event)

    def wheelEvent(self, event):
        self._scroll_files(event)
        event.accept()

    def _scroll_files(self, event):
        bar = self.files_scroll.horizontalScrollBar()
        delta = event.angleDelta().y() or event.angleDelta().x()
        bar.setValue(bar.value() - delta)
        self.wheeled.emit()

    def resizeEvent(self, event):
        super().resizeEvent(event)
        self._elide_names()
        self._place_lines()

    def _place_lines(self):
        if not hasattr(self, "_lines"):
            return
        margins = self.layout().contentsMargins()
        available = self.width() - margins.left() - margins.right() - 2 * self.layout().spacing() - self._size_width
        self.names.setFixedWidth(max(self.names.minimumSizeHint().width(), round(available * 4 / 15)))
        self.layout().activate()
        left = self.names.geometry().right()
        right = self.files_scroll.geometry().left()
        file_right = self.files_scroll.geometry().right()
        size_left = self.sizes.geometry().left()
        self._lines.rows = max(2, len(self._full_names))
        self._lines.row_h = self._row_h
        self._lines.top = self.layout().contentsMargins().top()
        self._lines.split_x = int((left + right) / 2) if right > left else left
        self._lines.split2_x = int((file_right + size_left) / 2) if size_left > file_right else 0
        self._lines.color = self._line
        self._lines.setGeometry(self.rect())
        self._lines.show()
        self._lines.raise_()
        self._lines.update()

    def _elide_names(self):
        bold = QFont(self.font())
        bold.setBold(True)
        metrics = QFontMetrics(bold)
        labels = []
        for index in range(self.names_col.count()):
            item = self.names_col.itemAt(index)
            widget = item.widget() if item is not None else None
            if isinstance(widget, QLabel):
                labels.append(widget)
        for label, full in zip(labels, self._full_names):
            label.setText(full)
            label.setMinimumWidth(metrics.horizontalAdvance(full) + 8)

    def _clear(self, layout):
        while layout.count():
            item = layout.takeAt(0)
            widget = item.widget()
            if widget is not None:
                widget.deleteLater()


class SeekBar(QSlider):
    """A click anywhere on the bar jumps to that moment."""

    def __init__(self, orientation):
        super().__init__(orientation)
        self._chapters = []
        self._chapter_duration = 0
        self._buffered = []

    def mousePressEvent(self, event):
        if event.button() == Qt.MouseButton.LeftButton:
            self._jump(event.position().x())
            self.setSliderDown(True)
            event.accept()
            return
        super().mousePressEvent(event)

    def mouseMoveEvent(self, event):
        if self.isSliderDown():
            self._jump(event.position().x())
            event.accept()
            return
        super().mouseMoveEvent(event)

    def mouseReleaseEvent(self, event):
        if event.button() == Qt.MouseButton.LeftButton and self.isSliderDown():
            self._jump(event.position().x())
            self.setSliderDown(False)
            event.accept()
            return
        super().mouseReleaseEvent(event)

    def hideEvent(self, event):
        # Cancel a scrub when its window hides without seeking on dismissal.
        blocked = self.blockSignals(True)
        self.setSliderDown(False)
        self.blockSignals(blocked)
        super().hideEvent(event)

    def _jump(self, x):
        span = max(1, self.width() - 1)
        ratio = min(1.0, max(0.0, float(x) / span))
        value = int(round(self.minimum() + ratio * (self.maximum() - self.minimum())))
        self.setValue(value)

    def set_chapters(self, times, duration):
        self._chapters = list(times or [])
        self._chapter_duration = float(duration or 0)
        self.update()

    def set_buffered(self, ranges, duration):
        buffered = []
        if duration > 0:
            for item in ranges if isinstance(ranges, list) else []:
                try:
                    start, end = float(item["start"]), float(item["end"])
                except (KeyError, TypeError, ValueError):
                    continue
                if math.isfinite(start) and math.isfinite(end):
                    start, end = max(0, start / duration), min(1, end / duration)
                    if start < end:
                        buffered.append((start, end))
        if buffered != self._buffered:
            self._buffered = buffered
            self.update()

    def paintEvent(self, event):
        super().paintEvent(event)
        painter = QPainter(self)
        if self._buffered:
            option = QStyleOptionSlider()
            self.initStyleOption(option)
            groove = self.style().subControlRect(QStyle.ComplexControl.CC_Slider, option,
                                                 QStyle.SubControl.SC_SliderGroove, self)
            handle = self.style().subControlRect(QStyle.ComplexControl.CC_Slider, option,
                                                 QStyle.SubControl.SC_SliderHandle, self)
            left, span = handle.width() / 2, self.width() - handle.width()
            for start, end in self._buffered:
                x = max(left + start * span, handle.right() + 1)
                width = left + end * span - x
                if width > 0:
                    painter.fillRect(QRectF(x, groove.y(), width, groove.height()), QColor("#808080"))
        duration = self._chapter_duration
        if duration <= 0 or not self._chapters:
            painter.end()
            return
        color = self.palette().color(QPalette.ColorRole.WindowText)
        painter.setPen(QPen(color, 2))
        groove = self.height() / 2
        span = max(1, self.width())
        for mark in self._chapters:
            if mark <= 0.05 or mark >= duration - 0.05:
                continue
            x = mark / duration * span
            painter.drawLine(QPointF(x, groove - 7), QPointF(x, groove + 7))
        painter.end()


class QuietSpin(QSpinBox):
    """A number field. The wheel does not change it."""

    def wheelEvent(self, event):
        event.ignore()


class TickSlider(QWidget):
    """A size control. The ball sits on a step, and the wheel does not move it."""

    valueChanged = Signal(int)

    def __init__(self, parent=None):
        super().__init__(parent)
        self._lo = 0
        self._hi = 1
        self._value = 0
        self.setMinimumSize(180, 28)
        self.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Fixed)
        self.setFocusPolicy(Qt.FocusPolicy.NoFocus)

    def setRange(self, lo, hi):
        self._lo = int(lo)
        self._hi = max(self._lo, int(hi))
        self._value = min(self._hi, max(self._lo, self._value))
        self.update()

    def setValue(self, value):
        value = min(self._hi, max(self._lo, int(value)))
        if value == self._value:
            self.update()
            return
        self._value = value
        self.update()
        self.valueChanged.emit(value)

    def value(self):
        return self._value

    def wheelEvent(self, event):
        event.ignore()

    def _span(self):
        return max(1, self._hi - self._lo)

    def _x_for(self, value):
        pad = 8
        room = max(1, self.width() - pad * 2)
        return pad + (value - self._lo) * room / self._span()

    def _value_at(self, x):
        pad = 8
        room = max(1, self.width() - pad * 2)
        raw = self._lo + (x - pad) * self._span() / room
        return min(self._hi, max(self._lo, int(round(raw))))

    def mousePressEvent(self, event):
        if event.button() == Qt.MouseButton.LeftButton:
            self.setValue(self._value_at(event.position().x()))
            event.accept()
            return
        super().mousePressEvent(event)

    def mouseMoveEvent(self, event):
        if event.buttons() & Qt.MouseButton.LeftButton:
            self.setValue(self._value_at(event.position().x()))
            event.accept()
            return
        super().mouseMoveEvent(event)

    def paintEvent(self, _event):
        painter = QPainter(self)
        painter.setRenderHint(QPainter.RenderHint.Antialiasing, True)
        ink = self.palette().color(QPalette.ColorRole.WindowText)
        y = self.height() / 2
        pad = 8
        painter.setPen(QPen(ink, 1))
        painter.drawLine(QPointF(pad, y), QPointF(self.width() - pad, y))
        steps = self._span()
        marks = steps if steps <= 32 else 24
        for index in range(marks + 1):
            x = pad + index * (self.width() - pad * 2) / marks
            painter.drawLine(QPointF(x, y - 4), QPointF(x, y + 4))
        painter.setPen(Qt.PenStyle.NoPen)
        painter.setBrush(ink)
        painter.drawEllipse(QPointF(self._x_for(self._value), y), 6, 6)
        painter.end()


class StepScale(QWidget):
    """Seven sizes around the usual one. The ball sits on a mark."""

    valueChanged = Signal(int)

    def __init__(self, standard):
        super().__init__()
        self._standard = int(standard)
        self._offset = 0
        self._numbers = False
        self.setMinimumWidth(180)
        self.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Fixed)
        self.setFocusPolicy(Qt.FocusPolicy.NoFocus)

    def setValue(self, value):
        offset = max(-3, min(3, int(value) - self._standard))
        if offset == self._offset:
            self.update()
            return
        self._offset = offset
        self.update()
        self.valueChanged.emit(self.value())

    def value(self):
        return self._standard + self._offset

    def wheelEvent(self, event):
        event.ignore()

    def _xs(self):
        pad = 10
        room = max(1, self.width() - pad * 2)
        return [pad + index * room / 6.0 for index in range(7)]

    def _offset_at(self, x):
        xs = self._xs()
        nearest = min(range(7), key=lambda index: abs(xs[index] - x))
        return nearest - 3

    def mousePressEvent(self, event):
        if event.button() == Qt.MouseButton.LeftButton:
            self.setValue(self._standard + self._offset_at(event.position().x()))
            event.accept()
            return
        super().mousePressEvent(event)

    def mouseMoveEvent(self, event):
        if event.buttons() & Qt.MouseButton.LeftButton:
            self.setValue(self._standard + self._offset_at(event.position().x()))
            event.accept()
            return
        super().mouseMoveEvent(event)

    def paintEvent(self, _event):
        painter = QPainter(self)
        painter.setRenderHint(QPainter.RenderHint.Antialiasing, True)
        ink = self.palette().color(QPalette.ColorRole.WindowText)
        xs = self._xs()
        line_y = self.height() / 2 - (8 if self._numbers else 0)
        painter.setPen(QPen(ink, 1))
        painter.drawLine(QPointF(xs[0], line_y), QPointF(xs[-1], line_y))
        for x in xs:
            painter.drawLine(QPointF(x, line_y - 4), QPointF(x, line_y + 4))
        painter.setPen(Qt.PenStyle.NoPen)
        painter.setBrush(ink)
        painter.drawEllipse(QPointF((xs[0] + xs[-1]) / 2 if self._offset == 0 else xs[self._offset + 3], line_y), 5, 5)
        if self._numbers:
            font = QFont(self.font())
            font.setPointSize(7)
            painter.setFont(font)
            painter.setPen(ink)
            for step, x in zip(range(-3, 4), xs):
                painter.drawText(
                    QRectF(x - 18, line_y + 6, 36, 14),
                    Qt.AlignmentFlag.AlignHCenter | Qt.AlignmentFlag.AlignTop,
                    str(self._standard + step),
                )
        painter.end()

    def set_numbers(self, shown):
        shown = bool(shown)
        if not getattr(self, "_base_h", 0):
            self._base_h = max(self.height(), 28)
        self._numbers = shown
        self.setFixedHeight(self._base_h + (14 if shown else 0))
        self.update()


class IconButton(QPushButton):
    def __init__(self, kind):
        super().__init__()
        self.kind = kind
        self._ink = QColor("#F3EFE6")
        self._ink_on = QColor("#F7F4EE")
        self._accent = QColor("#9A3A52")
        self._ready_on = QColor("#3EAD62")
        self._ready_off = QColor("#C4453C")
        self._silent = False
        self.setObjectName("icon")
        self.setFixedSize(40, 36)
        self.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.setCursor(Qt.CursorShape.PointingHandCursor)
        self.setAttribute(Qt.WidgetAttribute.WA_NoMousePropagation, True)

    def hitButton(self, point):
        return self.rect().contains(point)

    def set_kind(self, kind):
        if self.kind != kind:
            self.kind = kind
            self.update()

    def set_ink(self, ink, ink_on, accent):
        self._ink = QColor(ink)
        self._ink_on = QColor(ink_on)
        self._accent = QColor(accent)
        self.update()

    def set_silent(self, silent):
        silent = bool(silent)
        if self._silent == silent:
            return
        self._silent = silent
        self.update()

    def set_quality(self, height):
        label = quality_label(height)
        if label == getattr(self, "_quality", None):
            return
        self._quality = label
        font = QFont(self.font())
        font.setPixelSize(18)
        font.setBold(False)
        width = max(40, QFontMetrics(font).horizontalAdvance(label) + 12)
        self.setStyleSheet("min-width: {0}px; max-width: {0}px;".format(width))
        self.setFixedWidth(width)
        self.setAccessibleName(tr(120) + ": " + self._quality)
        self.update()

    def paintEvent(self, event):
        if self.kind == "send":
            painter = QPainter(self)
            painter.setRenderHint(QPainter.RenderHint.Antialiasing, True)
            color = QColor(self._accent)
            cx = self.width() / 2
            cy = self.height() / 2
            radius = min(self.width(), self.height()) / 2 - 2
            painter.setBrush(Qt.BrushStyle.NoBrush)
            painter.setPen(QPen(color, 1.6))
            painter.drawEllipse(QPointF(cx, cy), radius, radius)
            inset = radius - 4
            tip = cy - inset
            tail = cy + inset
            painter.drawLine(QPointF(cx, tail), QPointF(cx, tip))
            painter.drawLine(QPointF(cx, tip), QPointF(cx - 4, tip + 5))
            painter.drawLine(QPointF(cx, tip), QPointF(cx + 4, tip + 5))
            painter.end()
            return
        super().paintEvent(event)
        painter = QPainter(self)
        painter.setRenderHint(QPainter.RenderHint.Antialiasing, True)
        color = QColor(self._ink)
        if self.isChecked() and self.kind == "mute":
            color = QColor("#C4453C")
        elif self.isChecked() and self.kind in ("speaker", "tracks", "quality"):
            color = QColor(self._accent)
        elif self.isChecked():
            color = QColor(self._ink_on)
        if not self.isEnabled():
            color.setAlpha(90)
        pen = QPen(color, 1.6)
        pen.setCapStyle(Qt.PenCapStyle.RoundCap)
        pen.setJoinStyle(Qt.PenJoinStyle.RoundJoin)
        painter.setPen(pen)
        painter.setBrush(Qt.BrushStyle.NoBrush)
        cx = self.width() / 2
        cy = self.height() / 2
        kind = self.kind
        if kind == "play":
            painter.setBrush(color)
            path = QPainterPath()
            path.moveTo(cx - 5, cy - 7)
            path.lineTo(cx - 5, cy + 7)
            path.lineTo(cx + 8, cy)
            path.closeSubpath()
            painter.drawPath(path)
        elif kind == "pause":
            painter.setPen(Qt.PenStyle.NoPen)
            painter.setBrush(color)
            painter.drawRoundedRect(int(cx - 6), int(cy - 7), 4, 14, 1, 1)
            painter.drawRoundedRect(int(cx + 2), int(cy - 7), 4, 14, 1, 1)
        elif kind == "ready":
            painter.setPen(Qt.PenStyle.NoPen)
            painter.setBrush(self._ready_on if self.isChecked() else self._ready_off)
            painter.drawEllipse(QPointF(cx, cy), 7, 7)
        elif kind == "chat":
            painter.setPen(QPen(self._ink, 1.6))
            if self.isChecked():
                painter.setBrush(self._accent)
            painter.drawRoundedRect(int(cx - 8), int(cy - 6), 16, 11, 2, 2)
            painter.setBrush(Qt.BrushStyle.NoBrush)
            path = QPainterPath()
            path.moveTo(cx - 3, cy + 5)
            path.lineTo(cx - 6, cy + 8)
            path.lineTo(cx + 1, cy + 5)
            painter.drawPath(path)
        elif kind == "room":
            painter.setPen(QPen(self._ink, 1.6))
            if self.isChecked():
                painter.setBrush(self._accent)
            painter.drawRoundedRect(int(cx - 8), int(cy - 7), 16, 14, 2, 2)
            painter.setBrush(Qt.BrushStyle.NoBrush)
            painter.drawLine(QPointF(cx + 3, cy - 7), QPointF(cx + 3, cy + 7))
        elif kind == "send":
            return
        elif kind in ("arrow_right", "arrow_left"):
            direction = 1 if kind == "arrow_right" else -1
            painter.drawLine(QPointF(cx - 8, cy), QPointF(cx + 8, cy))
            painter.drawLine(QPointF(cx + 8 * direction, cy), QPointF(cx + 2 * direction, cy - 6))
            painter.drawLine(QPointF(cx + 8 * direction, cy), QPointF(cx + 2 * direction, cy + 6))
        elif kind == "arrow_up":
            painter.drawLine(QPointF(cx, cy + 8), QPointF(cx, cy - 8))
            painter.drawLine(QPointF(cx, cy - 8), QPointF(cx - 6, cy - 2))
            painter.drawLine(QPointF(cx, cy - 8), QPointF(cx + 6, cy - 2))
        elif kind in ("seek_back", "seek_forward"):
            painter.save()
            painter.translate(cx, cy)
            if kind == "seek_forward":
                painter.scale(-1, 1)
            painter.drawArc(QRectF(-9, -9, 18, 18), 225 * 16, 270 * 16)
            painter.drawLine(QPointF(-6, -6), QPointF(-1, -6))
            painter.drawLine(QPointF(-6, -6), QPointF(-6, -11))
            painter.restore()
            font = QFont(self.font())
            font.setPixelSize(10)
            painter.setFont(font)
            painter.drawText(QRectF(cx - 7, cy - 6, 14, 12), Qt.AlignmentFlag.AlignCenter, "10")
        elif kind == "gear":
            painter.setPen(Qt.PenStyle.NoPen)
            painter.setBrush(color)
            for step in range(6):
                painter.save()
                painter.translate(cx, cy)
                painter.rotate(step * 60)
                painter.drawRoundedRect(-2, -8, 4, 4, 1, 1)
                painter.restore()
            painter.drawEllipse(QPointF(cx, cy), 5.4, 5.4)
            painter.setCompositionMode(QPainter.CompositionMode.CompositionMode_Clear)
            painter.setBrush(Qt.GlobalColor.transparent)
            painter.drawEllipse(QPointF(cx, cy), 2.2, 2.2)
        elif kind == "speaker":
            painter.setBrush(color)
            path = QPainterPath()
            path.moveTo(cx - 7, cy - 3)
            path.lineTo(cx - 3, cy - 3)
            path.lineTo(cx + 1, cy - 7)
            path.lineTo(cx + 1, cy + 7)
            path.lineTo(cx - 3, cy + 3)
            path.lineTo(cx - 7, cy + 3)
            path.closeSubpath()
            painter.drawPath(path)
            painter.setBrush(Qt.BrushStyle.NoBrush)
            painter.drawArc(int(cx + 2), int(cy - 4), 6, 8, -50 * 16, 100 * 16)
            if self._silent:
                painter.setPen(QPen(QColor("#C4453C"), 3, Qt.PenStyle.SolidLine, Qt.PenCapStyle.RoundCap))
                painter.drawLine(QPointF(cx - 6, cy - 6), QPointF(cx + 7, cy + 5))
        elif kind == "tracks":
            painter.drawLine(QPointF(cx - 6, cy - 5), QPointF(cx + 6, cy - 5))
            painter.drawLine(QPointF(cx - 6, cy), QPointF(cx + 3, cy))
            painter.drawLine(QPointF(cx - 6, cy + 5), QPointF(cx + 6, cy + 5))
        elif kind == "quality":
            font = painter.font()
            font.setPixelSize(18)
            font.setBold(False)
            painter.setFont(font)
            painter.drawText(self.rect(), Qt.AlignmentFlag.AlignCenter, getattr(self, "_quality", "—"))
        elif kind == "add":
            painter.drawLine(QPointF(cx - 5, cy), QPointF(cx + 5, cy))
            painter.drawLine(QPointF(cx, cy - 5), QPointF(cx, cy + 5))
        elif kind == "link":
            painter.translate(cx, cy)
            for x in (-8, 0):
                painter.drawRoundedRect(QRectF(x, -3, 8, 6), 2, 2)
            painter.drawLine(QPointF(-3, 0), QPointF(3, 0))
        elif kind == "share":
            painter.drawLine(QPointF(cx - 4.5, cy), QPointF(cx + 4, cy - 4.5))
            painter.drawLine(QPointF(cx - 4.5, cy), QPointF(cx + 4, cy + 4.5))
            painter.setPen(Qt.PenStyle.NoPen)
            painter.setBrush(color)
            for point in (QPointF(cx - 4.5, cy), QPointF(cx + 4, cy - 4.5), QPointF(cx + 4, cy + 4.5)):
                painter.drawEllipse(point, 2.0, 2.0)
        elif kind == "mute":
            painter.setPen(Qt.PenStyle.NoPen)
            painter.setBrush(color)
            painter.drawEllipse(QPointF(cx - 3.2, cy + 3.2), 4.2, 3.1)
            painter.setBrush(Qt.BrushStyle.NoBrush)
            painter.setPen(QPen(color, 1.6))
            painter.drawLine(QPointF(cx + 0.6, cy + 2), QPointF(cx + 0.6, cy - 6))
            painter.drawLine(QPointF(cx - 6, cy - 6), QPointF(cx + 7, cy + 5))
        painter.end()


class ColorDisc(QWidget):
    picked = Signal(str)
    """A hue circle. The middle is white. A click chooses the color under the pointer."""

    def __init__(self, color):
        super().__init__()
        self.setFixedSize(220, 220)
        self._radius = 100
        self._image = None
        self._chosen = QColor(hex_color(color, "#FFFFFF"))
        self.setCursor(Qt.CursorShape.PointingHandCursor)

    def color(self):
        return self._chosen

    def _bitmap(self):
        if self._image is not None:
            return self._image
        size = self.width()
        scale = 2
        image = QImage(size * scale, size * scale, QImage.Format.Format_ARGB32_Premultiplied)
        image.fill(Qt.GlobalColor.transparent)
        center = size * scale / 2.0
        radius = self._radius * scale
        painter = QPainter(image)
        painter.setRenderHint(QPainter.RenderHint.Antialiasing, True)
        clip = QPainterPath()
        clip.addEllipse(QPointF(center, center), radius, radius)
        painter.setClipPath(clip)
        hue_grad = QConicalGradient(QPointF(center, center), 0.0)
        for stop, rgb in (
            (0.0, (255, 0, 0)),
            (1.0 / 6.0, (255, 0, 255)),
            (2.0 / 6.0, (0, 0, 255)),
            (3.0 / 6.0, (0, 255, 255)),
            (4.0 / 6.0, (0, 255, 0)),
            (5.0 / 6.0, (255, 255, 0)),
            (1.0, (255, 0, 0)),
        ):
            hue_grad.setColorAt(stop, QColor(*rgb))
        painter.fillRect(image.rect(), hue_grad)
        sat_grad = QRadialGradient(QPointF(center, center), radius)
        sat_grad.setColorAt(0.0, QColor(255, 255, 255, 255))
        sat_grad.setColorAt(1.0, QColor(255, 255, 255, 0))
        painter.fillRect(image.rect(), sat_grad)
        painter.end()
        self._image = image
        return image

    def _at(self, point):
        center = self.width() / 2
        dx = point.x() - center
        dy = point.y() - center
        rgb = wheel_rgb(dx, dy, self._radius)
        if rgb is None:
            dist = math.hypot(dx, dy) or 1
            scale = self._radius / dist
            rgb = wheel_rgb(dx * scale, dy * scale, self._radius)
        if rgb is None:
            return
        self._chosen = QColor(*rgb)
        self.update()
        self.picked.emit(self._chosen.name().upper())

    def set_color(self, name):
        self._chosen = QColor(name)
        self.update()

    def mousePressEvent(self, event):
        if event.button() == Qt.MouseButton.LeftButton:
            self._at(event.position())
            event.accept()

    def mouseMoveEvent(self, event):
        if event.buttons() & Qt.MouseButton.LeftButton:
            self._at(event.position())
            event.accept()

    def paintEvent(self, event):
        painter = QPainter(self)
        painter.setRenderHint(QPainter.RenderHint.Antialiasing, True)
        painter.setRenderHint(QPainter.RenderHint.SmoothPixmapTransform, True)
        painter.drawImage(QRectF(0, 0, self.width(), self.height()), self._bitmap())
        center = self.width() / 2
        hue, sat, _value, _alpha = self._chosen.getHsvF()
        if hue < 0:
            hue = 0
        angle = math.radians(hue * 360)
        dist = max(0.0, min(1.0, sat)) * self._radius
        mark_x = center + dist * math.cos(angle)
        mark_y = center + dist * math.sin(angle)
        painter.setPen(QPen(QColor("#16140F"), 2))
        painter.setBrush(self._chosen)
        painter.drawEllipse(QPointF(mark_x, mark_y), 6, 6)
        painter.end()


class ColorPick(QDialog):
    def __init__(self, color, title, parent):
        super().__init__(parent)
        self.setWindowTitle(title)
        self.setModal(True)
        self.picked = None
        root = QVBoxLayout(self)
        self.disc = ColorDisc(color)
        self.disc.picked.connect(self._show_color)
        root.addWidget(self.disc, 0, Qt.AlignmentFlag.AlignHCenter)
        self.sample = QLabel("")
        self.sample.setFixedHeight(28)
        root.addWidget(self.sample)
        self.hex = QLineEdit(self.disc.color().name().upper())
        self.hex.setMaxLength(7)
        self.hex.textEdited.connect(self._typed)
        root.addWidget(self.hex)
        buttons = QHBoxLayout()
        ok = QPushButton(tr(43))
        cancel = QPushButton(tr(44))
        self._ok_button = ok
        self._cancel_button = cancel
        ok.clicked.connect(self._accept)
        cancel.clicked.connect(self.reject)
        buttons.addWidget(ok)
        buttons.addWidget(cancel)
        root.addLayout(buttons)
        self._show_color(self.hex.text())
        self.setFixedSize(self.sizeHint())

    def _show_color(self, text):
        self.sample.setStyleSheet(
            "background: {}; border: 1px solid #5C584F;".format(text)
        )
        if self.hex.text().upper() != text:
            self.hex.setText(text)

    def _typed(self, text):
        found = hex_color(text, "")
        if not found:
            return
        self.disc.set_color(found)
        self._show_color(found)

    def _accept(self):
        found = hex_color(self.hex.text(), "")
        self.picked = found or self.disc.color().name().upper()
        self.accept()


class BoxCheck(QCheckBox):
    """A square with a visible fill, sitting on its own."""

    def __init__(self):
        super().__init__()
        self.setText("")
        self.setFixedSize(18, 18)
        self.setCursor(Qt.CursorShape.PointingHandCursor)
        self.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self._fill = QColor("#2A2824")
        self._line = QColor("#5C584F")
        self._mark = QColor("#F4F1EA")
        self._on = QColor("#9A3A52")

    def set_colors(self, fill, line, mark, on):
        self._fill = QColor(fill)
        self._line = QColor(line)
        self._mark = QColor(mark)
        self._on = QColor(on)
        self.update()

    def paintEvent(self, event):
        painter = QPainter(self)
        painter.setRenderHint(QPainter.RenderHint.Antialiasing, True)
        painter.setPen(QPen(self._on if self.isChecked() else self._line, 1))
        painter.setBrush(self._on if self.isChecked() else self._fill)
        painter.drawRoundedRect(self.rect().adjusted(1, 1, -2, -2), 3, 3)
        if self.isChecked():
            painter.setPen(QPen(self._mark, 2))
            painter.drawLine(QPointF(4, 9), QPointF(7, 12))
            painter.drawLine(QPointF(7, 12), QPointF(14, 5))
        painter.end()


class RoundSwatch(QPushButton):
    def __init__(self):
        super().__init__()
        self._color = QColor("#FFFFFF")
        self.setFixedSize(28, 28)
        self.setCursor(Qt.CursorShape.PointingHandCursor)
        self.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.setObjectName("swatch")

    def set_color(self, value):
        self._color = QColor(value)
        self.update()

    def paintEvent(self, _event):
        painter = QPainter(self)
        painter.setRenderHint(QPainter.RenderHint.Antialiasing, True)
        painter.setPen(QPen(self.palette().color(QPalette.ColorRole.ButtonText), 1))
        painter.setBrush(self._color)
        painter.drawEllipse(QRectF(1, 1, self.width() - 2, self.height() - 2))
        painter.end()


class PencilButton(QPushButton):
    def __init__(self):
        super().__init__()
        self.setFixedSize(28, 28)
        self.setCursor(Qt.CursorShape.PointingHandCursor)
        self.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.setObjectName("swatch")

    def paintEvent(self, _event):
        painter = QPainter(self)
        painter.setRenderHint(QPainter.RenderHint.Antialiasing, True)
        color = self.palette().color(QPalette.ColorRole.WindowText)
        painter.translate(self.width() / 2, self.height() / 2)
        painter.rotate(-45)
        pen = QPen(color, 1.4)
        pen.setCapStyle(Qt.PenCapStyle.RoundCap)
        pen.setJoinStyle(Qt.PenJoinStyle.RoundJoin)
        painter.setPen(pen)
        painter.setBrush(color)
        painter.drawRoundedRect(QRectF(-8, -2.2, 11, 4.4), 0.6, 0.6)
        tip = QPainterPath()
        tip.moveTo(3, -2.2)
        tip.lineTo(8, 0)
        tip.lineTo(3, 2.2)
        tip.closeSubpath()
        painter.drawPath(tip)
        painter.end()


class StarPassword(QLineEdit):
    """The field always shows five stars, so the length stays hidden."""

    def __init__(self, text=""):
        super().__init__()
        self._secret = str(text or "")
        self.setContextMenuPolicy(Qt.ContextMenuPolicy.NoContextMenu)
        self.setAcceptDrops(False)
        self._show()

    def text(self):
        return self._secret

    def setText(self, text):
        self._secret = str(text or "")
        self._show()

    def _show(self):
        super().setText("*****" if self._secret else "")
        self.setCursorPosition(len(super().text()))

    def keyPressEvent(self, event):
        if self.isReadOnly():
            return
        if event.key() in (Qt.Key.Key_Return, Qt.Key.Key_Enter):
            self.returnPressed.emit()
            return
        if event.matches(QKeySequence.StandardKey.SelectAll):
            super().selectAll()
            return
        if event.matches(QKeySequence.StandardKey.Copy) or event.matches(QKeySequence.StandardKey.Cut):
            return
        # The mask has no character-to-secret mapping. Only select-all replaces it.
        selected = self.hasSelectedText() and len(self.selectedText()) == len(super().text())
        if event.matches(QKeySequence.StandardKey.Paste):
            pasted = QApplication.clipboard().text().replace("\n", "").replace("\r", "")
            self._secret = pasted if selected else self._secret + pasted
        elif event.key() in (Qt.Key.Key_Backspace, Qt.Key.Key_Delete):
            self._secret = "" if selected else self._secret[:-1]
        elif event.text() and event.text().isprintable() and not event.modifiers() & (
            Qt.KeyboardModifier.ControlModifier | Qt.KeyboardModifier.AltModifier
        ):
            self._secret = event.text() if selected else self._secret + event.text()
        else:
            return
        self._show()


class YouTubeConnect(QDialog):
    cookies_ready = Signal(object, int)
    changed = Signal()

    def __init__(self, parent):
        super().__init__(parent)
        self.setWindowTitle(tr(124))
        layout = QVBoxLayout(self)
        note = QLabel(tr(136))
        note.setWordWrap(True)
        layout.addWidget(note)
        form = QFormLayout()
        self.browser = QComboBox()
        browsers = detected_browsers()
        if not browsers:
            browsers = [(trf(141, name), key, "") for name, key in
                        (("Firefox", "firefox"), ("Chromium", "chromium"))]
        for name, key, profile in browsers:
            self.browser.addItem(name, key)
            self.browser.setItemData(self.browser.count() - 1, profile, Qt.ItemDataRole.UserRole + 1)
        form.addRow(tr(125), self.browser)
        self.profile = QLineEdit()
        self.profile.setPlaceholderText(tr(127))
        self.browser.currentIndexChanged.connect(lambda _index: self.profile.clear())
        profile_row = QHBoxLayout()
        profile_row.addWidget(self.profile, 1)
        self.browse = QPushButton("…")
        self.browse.setAutoDefault(False)
        self.browse.setToolTip(tr(128))
        self.browse.setAccessibleName(tr(128))
        self.browse.clicked.connect(self._choose_profile)
        profile_row.addWidget(self.browse)
        form.addRow(tr(126), profile_row)
        layout.addLayout(form)
        self.status = QLabel(tr(137) if cookie_file().is_file() else "")
        self.status.setWordWrap(True)
        self.status.setTextFormat(Qt.TextFormat.PlainText)
        layout.addWidget(self.status)
        self.remove = QPushButton(tr(134))
        self.remove.setAutoDefault(False)
        self.remove.setEnabled(cookie_file().is_file())
        self.remove.clicked.connect(self._remove)
        layout.addWidget(self.remove)
        buttons = QHBoxLayout()
        self.start = QPushButton(tr(129))
        self.start.setDefault(True)
        self.start.clicked.connect(self._import)
        close = QPushButton(tr(140))
        close.setAutoDefault(False)
        close.clicked.connect(self.reject)
        buttons.addWidget(self.start, 1)
        buttons.addWidget(close, 1)
        layout.addLayout(buttons)
        self.cookies_ready.connect(self._import_done)
        self.resize(440, self.sizeHint().height())

    def _choose_profile(self):
        path = QFileDialog.getExistingDirectory(self, tr(128))
        if path:
            self.profile.setText(path)

    def _import(self):
        self.status.setText(tr(130))
        for field in (self.browser, self.profile, self.browse, self.start, self.remove):
            field.setEnabled(False)
        threading.Thread(target=self._read_cookies,
                         args=(self.browser.currentData(), self.profile.text().strip()
                               or self.browser.currentData(Qt.ItemDataRole.UserRole + 1) or None),
                         daemon=True).start()

    def _read_cookies(self, browser, profile):
        cookies, error = None, 0
        try:
            cookies = extract_youtube_cookies(browser, profile)
        except FileNotFoundError:
            error = 139
        except ValueError:
            error = 132
        except Exception:
            error = 133
        try:
            self.cookies_ready.emit(cookies, error)
        except RuntimeError:
            pass

    def _import_done(self, cookies, error):
        if not self.isVisible():
            return
        account = has_account_cookies(cookies) if not error else False
        if not error:
            try:
                save_cookies(cookies)
                self.changed.emit()
            except OSError:
                error = 138
        result = tr(131) if account else tr_error(142)
        self.status.setText(tr_error(error) if error else result)
        for field in (self.browser, self.profile, self.browse, self.start):
            field.setEnabled(True)
        self.remove.setEnabled(cookie_file().is_file())

    def _remove(self):
        try:
            cookie_file().unlink(missing_ok=True)
        except OSError:
            self.status.setText(tr_error(165))
            return
        self.changed.emit()
        self.remove.setEnabled(False)
        self.status.setText(tr(135))


class ProxyConnect(QDialog):
    core_done = Signal(str, str)
    saved = Signal(dict)

    def __init__(self, proxy_manager=None, parent=None):
        super().__init__(parent)
        self.setWindowTitle(tr(178))
        self._manager = proxy_manager
        current = dict(proxy_manager.settings) if proxy_manager is not None else load_proxy_settings()
        layout = QVBoxLayout(self)
        form = QFormLayout()

        self.enabled_box = BoxCheck()
        self.enabled_box.setChecked(bool(current.get("enabled")))
        look_theme = "dark"
        accent = "#9A3A52"
        if parent is not None and hasattr(parent, "app"):
            app_cfg = parent.app.store.data["appearance"]
            look_theme = _shown_theme(app_cfg.get("theme"))
            accent = app_cfg.get("accentColor") or accent
        pal = _palette(look_theme, accent)
        self.enabled_box.set_colors(pal["field"], pal["border"], pal["on_fg"], pal["accent"])
        form.addRow(tr(180), self.enabled_box)

        self.mode = QComboBox()
        self.mode.addItem("Xray (VLESS Reality / XHTTP / VMess / Trojan / SS)", "xray")
        self.mode.addItem("sing-box (VLESS / Hysteria2 / TUIC / Reality)", "singbox")
        self.mode.addItem(tr(194), "manual")
        mode_idx = self.mode.findData(current.get("mode") if current.get("mode") in PROXY_MODES else "xray")
        self.mode.setCurrentIndex(max(0, mode_idx))
        form.addRow(tr(181), self.mode)

        self.link = QLineEdit(str(current.get("link") or ""))
        self.link.setPlaceholderText("vless://... | vmess://... | trojan://... | ss://... | hy2://... | tuic://...")
        form.addRow(tr(182), self.link)

        self.detected = QLabel("")
        self.detected.setObjectName("muted")
        self.detected.setWordWrap(True)
        form.addRow("", self.detected)

        self.raw_config = QTextEdit()
        self.raw_config.setPlainText(str(current.get("rawConfig") or ""))
        self.raw_config.setPlaceholderText("{ ... }")
        self.raw_config.setFixedHeight(96)
        form.addRow(tr(183), self.raw_config)

        self.manual_url = QLineEdit(str(current.get("manualUrl") or ""))
        self.manual_url.setPlaceholderText("socks5://127.0.0.1:1080")
        form.addRow(tr(184), self.manual_url)

        core_row = QHBoxLayout()
        self.binary_path = QLineEdit(str(current.get("binaryPath") or ""))
        self.binary_path.setPlaceholderText(tr(127))
        self.browse_core = QPushButton("…")
        self.browse_core.setAutoDefault(False)
        self.browse_core.clicked.connect(self._choose_core)
        self.download_btn = QPushButton(tr(186))
        self.download_btn.setAutoDefault(False)
        self.download_btn.clicked.connect(self._download_core)
        core_row.addWidget(self.binary_path, 1)
        core_row.addWidget(self.browse_core)
        core_row.addWidget(self.download_btn)
        self._core_host = QWidget()
        self._core_host.setLayout(core_row)
        core_row.setContentsMargins(0, 0, 0, 0)
        form.addRow(tr(185), self._core_host)

        self.syncplay_box = BoxCheck()
        self.syncplay_box.setChecked(bool(current.get("routeSyncplay")))
        self.syncplay_box.set_colors(pal["field"], pal["border"], pal["on_fg"], pal["accent"])
        form.addRow(tr(189), self.syncplay_box)

        layout.addLayout(form)
        self._form = form

        self.status = QLabel("")
        self.status.setWordWrap(True)
        self.status.setTextFormat(Qt.TextFormat.PlainText)
        layout.addWidget(self.status)

        buttons = QHBoxLayout()
        self.apply_btn = QPushButton(tr(21))
        self.apply_btn.setDefault(True)
        self.apply_btn.clicked.connect(self._save)
        close = QPushButton(tr(140))
        close.setAutoDefault(False)
        close.clicked.connect(self.reject)
        buttons.addWidget(self.apply_btn, 1)
        buttons.addWidget(close, 1)
        layout.addLayout(buttons)

        self._binary_paths = {self.mode.currentData(): self.binary_path.text()}
        self._previous_mode = self.mode.currentData()
        self.mode.currentIndexChanged.connect(self._change_mode)
        self.link.textChanged.connect(lambda _t: self._update_detected())
        self.core_done.connect(self._on_core_downloaded)
        self._sync_fields()
        self._update_detected()
        self._show_initial_status()
        self.resize(520, self.sizeHint().height())

    def _show_initial_status(self):
        if self._manager is None:
            return
        state, text, _url = self._manager.status()
        if state == "off":
            self.status.setText(tr(192))
        else:
            self.status.setText(text)

    def _change_mode(self):
        self._binary_paths[self._previous_mode] = self.binary_path.text()
        self._previous_mode = self.mode.currentData()
        self.binary_path.setText(self._binary_paths.get(self._previous_mode, ""))
        self._sync_fields()

    def _sync_fields(self):
        kind = self.mode.currentData()
        is_manual = kind == "manual"
        for widget in (self.link, self.raw_config, self._core_host):
            widget.setEnabled(not is_manual)
        self.manual_url.setEnabled(is_manual)
        if not is_manual and not self.binary_path.text().strip():
            found = find_core(kind)
            if found:
                self.binary_path.setPlaceholderText(found)
            else:
                self.binary_path.setPlaceholderText(tr(127))

    def _update_detected(self):
        text = self.link.text().strip()
        if not text:
            self.detected.setText("")
            return
        try:
            info = parse_proxy_link(text)
            self.detected.setText(trf(195, info["summary"]))
        except ValueError:
            self.detected.setText(tr_error(175))

    def _choose_core(self):
        path, _ = QFileDialog.getOpenFileName(self, tr(193))
        if path:
            self.binary_path.setText(path)

    def _download_core(self):
        kind = self.mode.currentData()
        if kind not in ("xray", "singbox"):
            return
        self.status.setText(tr(187))
        self.mode.setEnabled(False)
        self.download_btn.setEnabled(False)
        self.apply_btn.setEnabled(False)
        threading.Thread(target=self._download_worker, args=(kind,), daemon=True).start()

    def _download_worker(self, kind):
        try:
            path = download_core(kind)
            err = ""
        except Exception as exc:
            path = ""
            err = str(exc)
        try:
            self.core_done.emit(path, err)
        except RuntimeError:
            pass

    def _on_core_downloaded(self, path, err):
        self.mode.setEnabled(True)
        self.download_btn.setEnabled(True)
        self.apply_btn.setEnabled(True)
        if err:
            self.status.setText(tr_error(176, err))
            return
        self.binary_path.setText(path)
        self.status.setText(trf(188, path))

    def settings_dict(self):
        return {
            "enabled": self.enabled_box.isChecked(),
            "mode": self.mode.currentData() or "xray",
            "link": self.link.text().strip(),
            "rawConfig": self.raw_config.toPlainText().strip(),
            "manualUrl": self.manual_url.text().strip(),
            "binaryPath": self.binary_path.text().strip(),
            "routeSyncplay": self.syncplay_box.isChecked(),
        }

    def _save(self):
        settings = self.settings_dict()
        try:
            validate_proxy_settings(settings)
        except (ValueError, TypeError, OverflowError, RecursionError):
            self.status.setText(tr_error(175))
            return
        self.saved.emit(settings)
        self.accept()


class SettingsDialog(QDialog):
    release_text = Signal(str)

    def __init__(self, appearance, connection, parent, page=1):
        super().__init__(parent)
        QApplication.instance().installEventFilter(self)
        self.setObjectName("settings")
        self.setWindowTitle(tr(15))
        self.setModal(True)
        self.appearance = None
        self.connection = None
        self.wants_connect = False
        self._theme_before = deepcopy(appearance)
        self._dev_before = deepcopy(parent._dev)
        self._panel_before = parent._panel_width
        self._position_before = deepcopy(parent._panel_pos)
        self._saved_dev = deepcopy(parent._dev)
        self._dev_loading = False
        self._side_layouts = []
        self._name_forms = []
        self._checking = False
        self._open_page = page
        self.release_text.connect(self._show_release)
        self._scrolls = []
        self._page_h = 0
        self._theme_light = False
        self._theme_dirty = False
        self._theme_timer = QTimer(self)
        self._theme_timer.setSingleShot(True)
        self._theme_timer.setInterval(40)
        self._theme_timer.timeout.connect(self._flush_theme)
        root = QVBoxLayout(self)
        self._dev_page = None
        self.tabs = QTabWidget()
        self.tabs.tabBar().setExpanding(False)
        self._dev_button = QPushButton(tr(77))
        self._dev_button.setObjectName("devtab")
        self._dev_button.setCheckable(True)
        self._dev_button.clicked.connect(self._open_dev)
        self.tabs.setCornerWidget(self._dev_button, Qt.Corner.TopRightCorner)
        self._dev_button.hide()
        self.tabs.currentChanged.connect(
            lambda _index: self._dev_button.setChecked(self.tabs.currentWidget() is self._dev_page)
        )
        root.addWidget(self.tabs)

        theme_page = QWidget()
        self._theme_page = theme_page
        theme_form = QFormLayout(theme_page)
        theme_form.setContentsMargins(23, 23, 23, 12)
        theme_form.setVerticalSpacing(12)
        theme_form.setHorizontalSpacing(32)
        theme_form.setLabelAlignment(Qt.AlignmentFlag.AlignLeft | Qt.AlignmentFlag.AlignVCenter)
        self._keep_side(theme_form)
        self._name_forms.append(theme_form)
        self.theme = QComboBox()
        self.theme.addItem(tr(143), "auto")
        self.theme.addItem(tr(23), "dark")
        self.theme.addItem(tr(24), "light")
        current = appearance.get("theme") or "auto"
        if current not in ("auto", "dark", "light"):
            current = "dark"
        self.theme.setCurrentIndex(max(0, self.theme.findData(current)))
        self._look_theme = _shown_theme(current)
        self._look_accent = appearance.get("accentColor")
        self.style_pick = QComboBox()
        self.style_pick.addItem(tr(72), "classic")
        self.style_pick.addItem(tr(73), "modern")
        picked_style = appearance.get("style") or "modern"
        self.style_pick.setCurrentIndex(1 if picked_style == "modern" else 0)
        self._kept_chat = hex_color(appearance.get("chatColor"), "#F4F1EA")
        self.accent = self._swatch(appearance.get("accentColor"), "#9A3A52")
        self.accent2 = self._swatch(appearance.get("accentColor2"), "#1F6A8A")
        accents = QWidget()
        accent_row = QHBoxLayout(accents)
        accent_row.setContentsMargins(0, 0, 0, 0)
        accent_row.setSpacing(0)
        accent_row.addWidget(self.accent)
        accent_row.addSpacing(28)
        accent_row.addWidget(self.accent2)
        accent_row.addStretch(1)
        row_h = max(self.theme.sizeHint().height(), self.style_pick.sizeHint().height())
        self.chat_size = StepScale(17)
        self.chat_size.setFixedHeight(row_h)
        self.chat_size.setValue(int(appearance.get("chatFontSize") or 17))
        self.ui_size = StepScale(13)
        self.ui_size.setFixedHeight(row_h)
        self.ui_size.setValue(int(appearance.get("uiFontSize") or 13))
        self.sub_size = StepScale(55)
        self.sub_size.setFixedHeight(row_h)
        self.sub_size.setValue(int(appearance.get("subFontSize") or 55))
        self.sub_font = QComboBox()
        chosen_font = font_name(appearance.get("subFont"))
        families = ["sans-serif"]
        for name in _font_families():
            if name not in families:
                families.append(name)
        if chosen_font not in families:
            families.insert(0, chosen_font)
        for name in families:
            self.sub_font.addItem(name, name)
        self.sub_font.setCurrentIndex(max(0, self.sub_font.findData(chosen_font)))
        self.sub_color = self._swatch(appearance.get("subColor"), "#FFFFFF")
        subtitles = QWidget()
        sub_row = QHBoxLayout(subtitles)
        sub_row.setContentsMargins(0, 0, 0, 0)
        sub_row.setSpacing(12)
        sub_row.addWidget(self.sub_font, 1)
        sub_row.addWidget(self.sub_color)
        theme_form.addRow(tr(22), self.theme)
        theme_form.addRow(tr(71), self.style_pick)
        theme_form.addRow(tr(26), accents)
        theme_form.addRow(tr(28), self.chat_size)
        theme_form.addRow(tr(29), self.ui_size)
        theme_form.addRow(tr(55), subtitles)
        theme_form.addRow(tr(54), self.sub_size)
        self._tr_rows = []
        self._tag_rows(theme_form, (
            (self.theme, 22), (self.style_pick, 71), (accents, 26),
            (self.chat_size, 28), (self.ui_size, 29), (subtitles, 55), (self.sub_size, 54),
        ))
        self.theme.currentIndexChanged.connect(lambda _index: self._preview_theme())
        self.style_pick.currentIndexChanged.connect(lambda _index: self._preview_theme())
        self.chat_size.valueChanged.connect(lambda _value: self._queue_theme(True))
        self.ui_size.valueChanged.connect(lambda _value: self._queue_theme(True))
        self.sub_size.valueChanged.connect(lambda _value: self._queue_theme(True))
        self.sub_font.currentIndexChanged.connect(lambda _index: self._preview_theme())
        self._theme_fields = (self.theme, self.style_pick, self.sub_font, self.chat_size,
                              self.ui_size, self.sub_size, accents, subtitles)
        for field in self._theme_fields:
            field.setFixedHeight(row_h)

        room = QWidget()
        self._room_page = room
        room_box = QVBoxLayout(room)
        room_box.setContentsMargins(23, 23, 23, 12)
        self._keep_side(room_box)
        room_form = QFormLayout()
        room_form.setContentsMargins(0, 0, 0, 0)
        room_form.setHorizontalSpacing(theme_form.horizontalSpacing())
        room_form.setVerticalSpacing(theme_form.verticalSpacing())
        self._name_forms.append(room_form)
        self.host = QLineEdit(str(connection.get("host") or "syncplay.pl"))
        self.port = QLineEdit(str(connection.get("port") or 8999))
        self.name = QLineEdit(str(connection.get("name") or ""))
        self.password = StarPassword(str(connection.get("password") or ""))
        self.room_name = QLineEdit(str(connection.get("room") or ""))
        for number, field in (
            (17, self.host),
            (18, self.port),
            (19, self.name),
            (20, self.password),
            (16, self.room_name),
        ):
            room_form.addRow(tr(number), field)
            self._tag_row(room_form, field, number)
            field.returnPressed.connect(self._connect_now)
        room_box.addLayout(room_form)
        connect_row = QHBoxLayout()
        connect_row.setContentsMargins(0, 0, 0, 0)
        connect_row.setSpacing(8)
        connect = QPushButton(tr(21))
        connect.clicked.connect(self._connect_now)
        self._connect = connect
        self._room_edit = PencilButton()
        self._room_edit.clicked.connect(self._edit_room)
        connect_row.addWidget(connect, 1)
        connect_row.addWidget(self._room_edit)
        room_box.addLayout(connect_row)
        self.port_error = QLabel("")
        self.port_error.setWordWrap(True)
        self.port_error.hide()
        room_box.addWidget(self.port_error)
        room_box.addStretch(1)
        self.youtube_connect = QPushButton(tr(124))
        self.youtube_connect.clicked.connect(self._connect_youtube)
        room_box.addWidget(self.youtube_connect)
        self.proxy_connect = QPushButton(tr(178))
        self.proxy_connect.clicked.connect(self._connect_proxy)
        room_box.addWidget(self.proxy_connect)
        self._room_fields = (self.host, self.port, self.name, self.password, self.room_name)
        self._room_editing = False
        self._apply_room_lock()
        self.tabs.addTab(room, tr(16))
        self.tabs.addTab(theme_page, tr(22))

        other = QWidget()
        other_form = QFormLayout(other)
        other_form.setContentsMargins(23, 23, 23, 12)
        other_form.setVerticalSpacing(7)
        room_box.setSpacing(other_form.verticalSpacing())
        self._keep_side(other_form)
        self._name_forms.append(other_form)
        self.language = QComboBox()
        self.language.addItem(tr(143), "System")
        for name in languages():
            label = tr(105) if name == "English" else tr(106) if name == "Russian" else name
            self.language.addItem(label, name)
        picked = str(appearance.get("language") or "English")
        index = self.language.findData(picked)
        if index < 0:
            index = max(0, self.language.findData("English"))
        self.language.setCurrentIndex(index)
        self.youtube_quality = QComboBox()
        for height in YOUTUBE_QUALITIES:
            self.youtube_quality.addItem(quality_label(height), height)
        self.youtube_quality.setCurrentIndex(self.youtube_quality.findData(youtube_quality(appearance.get("youtubeQuality"))))
        row_h = self.language.sizeHint().height()
        self.overlay = QComboBox()
        self.overlay.addItem(tr(36), "horizontal")
        self.overlay.addItem(tr(37), "vertical")
        overlay = appearance.get("volumeOverlay") or "horizontal"
        self.overlay.setCurrentIndex(1 if overlay == "vertical" else 0)
        self.main_panel = QComboBox()
        self.main_panel.addItem(tr(116), "right")
        self.main_panel.addItem(tr(117), "left")
        self.main_panel.setCurrentIndex(1 if appearance.get("mainPanel") == "left" else 0)
        self.main_panel.currentIndexChanged.connect(lambda _index: self._preview_theme())
        stepper = QWidget()
        stepper_row = QHBoxLayout(stepper)
        stepper_row.setContentsMargins(0, 0, 0, 0)
        stepper_row.setSpacing(0)
        self.vol_down = QPushButton("<")
        self.vol_down.setObjectName("step")
        self.vol_read = QLabel("100%")
        self.vol_read.setAlignment(Qt.AlignmentFlag.AlignCenter)
        self.vol_up = QPushButton(">")
        self.vol_up.setObjectName("step")
        self.vol_down.clicked.connect(lambda: self._nudge_volume_max(-5))
        self.vol_up.clicked.connect(lambda: self._nudge_volume_max(5))
        stepper_row.addWidget(self.vol_down)
        stepper_row.addWidget(self.vol_read, 1)
        stepper_row.addWidget(self.vol_up)
        self.volume_max = _volume_limit(appearance.get("volumeMax"))
        self._show_volume_max()
        other_form.addRow(tr(38), self.language)
        other_form.addRow(tr(144), self.youtube_quality)
        other_form.addRow(tr(115), self.main_panel)
        other_form.addRow(tr(35), self.overlay)
        other_form.addRow(tr(34), stepper)
        self._tag_rows(other_form, (
            (self.language, 38), (self.youtube_quality, 144),
            (self.main_panel, 115), (self.overlay, 35), (stepper, 34),
        ))
        self.autoplay = BoxCheck()
        self.autoplay.setChecked(bool(appearance.get("autoplayNext")))
        self.fastforward = BoxCheck()
        self.fastforward.setChecked(bool(appearance.get("fastforwardOnDesync", True)))
        self.slowdown = BoxCheck()
        self.slowdown.setChecked(bool(appearance.get("slowOnDesync", True)))
        self.check_updates = BoxCheck()
        self.check_updates.setChecked(bool(appearance.get("checkUpdates", True)))
        self.debug_mode = BoxCheck()
        self.debug_mode.setChecked(bool(appearance.get("debugMode", False)))
        look = _palette(self._look_theme, self._look_accent)
        for box in (self.autoplay, self.fastforward, self.slowdown, self.check_updates, self.debug_mode):
            box.set_colors(look["field"], look["border"], look["on_fg"], look["accent"])
        autoplay_row = self._check_row(other_form, tr(31), self.autoplay, row_h)
        self._tag_row(other_form, autoplay_row, 31)
        update_row = self._check_row(other_form, tr(67), self.check_updates, row_h)
        self._tag_row(other_form, update_row, 67)
        if UPDATE_CHANNEL == "draft":
            self.check_updates.setEnabled(False)
        self.check_updates.toggled.connect(lambda _checked: self._sync_update_row())
        debug_row = self._check_row(other_form, tr(196), self.debug_mode, row_h)
        self._tag_row(other_form, debug_row, 196)
        self._other_form = other_form
        self.download_logs = QPushButton(tr(197), other)
        self.download_logs.clicked.connect(self._download_logs)
        self.debug_mode.toggled.connect(self._on_debug_toggled)
        self.reset_other = QPushButton(tr(70))
        self.reset_other.clicked.connect(self._reset_standard)
        self.update_group = QWidget()
        update_layout = QVBoxLayout(self.update_group)
        update_layout.setContentsMargins(0, 0, 0, 0)
        update_layout.setSpacing(7)
        self.update_button = QPushButton(tr(62))
        self.update_button.clicked.connect(self._check_release)
        self.update_note = QLabel("")
        self.update_note.setWordWrap(True)
        self.download_button = QPushButton(tr(68))
        self.download_button.clicked.connect(self._open_release)
        self.download_button.hide()
        self._download_version = ""
        update_layout.addWidget(self.update_button, 0, Qt.AlignmentFlag.AlignLeft)
        update_layout.addWidget(self.update_note)
        update_layout.addWidget(self.download_button, 0, Qt.AlignmentFlag.AlignLeft)
        other_form.addRow(self.reset_other)
        self._sync_debug_button()
        self._other_page = other
        self.tabs.insertTab(1, other, tr(30))

        about = QWidget()
        self._about_content = about
        self._about_page = about
        about_layout = QVBoxLayout(about)
        about_layout.setContentsMargins(23, 23, 23, 23)
        self._keep_side(about_layout)
        about_layout.setSpacing(8)
        top = QHBoxLayout()
        top.setSpacing(20)
        identity = QVBoxLayout()
        identity.addStretch()
        self._logo = QLabel()
        self._logo.setFixedSize(100, 100)
        self._logo.setPixmap(QPixmap(str(Path(__file__).resolve().parent / "icon.png")).scaled(
            100, 100, Qt.AspectRatioMode.KeepAspectRatio, Qt.TransformationMode.SmoothTransformation))
        self._logo.setCursor(Qt.CursorShape.PointingHandCursor)
        self._logo.installEventFilter(self)
        identity.addWidget(self._logo, 0, Qt.AlignmentFlag.AlignHCenter)
        name = QLabel(APP_NAME)
        name.setObjectName("heading")
        identity.addWidget(name, 0, Qt.AlignmentFlag.AlignHCenter)
        identity.addStretch()
        top.addLayout(identity, 1)
        details = QVBoxLayout()
        details.setSpacing(8)
        details.addStretch()
        accent = hex_color(appearance.get("accentColor"), "#9A3A52")
        def link(text, url):
            label = QLabel('<a style="color: {}" href="{}">{}</a>'.format(accent, url, html.escape(text)))
            label.setTextInteractionFlags(Qt.TextInteractionFlag.TextBrowserInteraction)
            label.setOpenExternalLinks(True)
            label.setWordWrap(True)
            return label
        for title, text, url in (
            (tr(75), "github", "https://github.com/yrmuq/yucha"),
            (tr(146), "GPL-3.0-or-later", "https://github.com/yrmuq/yucha/blob/main/LICENSE"),
        ):
            details.addWidget(QLabel(title + ":"))
            details.addWidget(link(text, url))
        self._version = QLabel(trf(42, __version__))
        details.addWidget(self._version)
        self._logo_n = 0
        self._logo_at = 0.0
        details.addWidget(self.update_group)
        details.addStretch()
        top.addLayout(details, 1)
        about_layout.addLayout(top)
        about_layout.addStretch(1)
        about_layout.addSpacing(24)
        parts = QFrame()
        parts.setObjectName("partstable")
        parts.setStyleSheet("QFrame#partstable { border: 1px solid " + look["border"] + "; }")
        parts.setMinimumWidth(520)
        grid = QGridLayout(parts)
        grid.setContentsMargins(0, 0, 0, 0)
        grid.setSpacing(0)
        for column, title in enumerate((tr(147), tr(148), tr(149))):
            label = QLabel(title)
            label.setObjectName("heading")
            grid.addWidget(label, 0, column)
        for row, (name, upstream, detail) in enumerate((
            ("libmpv", "mpv-player/mpv", 150),
            ("Syncplay", "Syncplay/syncplay", 151),
            ("yt-dlp", "yt-dlp/yt-dlp", 152),
            ("PySide6", "pyside/pyside-setup", 153),
            ("python-mpv", "jaseg/python-mpv", 154),
            ("Twisted", "twisted/twisted", 155),
            ("CPython", "python/cpython", 156),
            ("Node.js", "nodejs/node", 157),
        ), 1):
            grid.addWidget(QLabel(name), row, 0, Qt.AlignmentFlag.AlignTop)
            grid.addWidget(link(upstream, "https://github.com/" + upstream), row, 1, Qt.AlignmentFlag.AlignTop)
            label = QLabel(tr(detail))
            label.setWordWrap(True)
            grid.addWidget(label, row, 2, Qt.AlignmentFlag.AlignTop)
        for index in range(grid.count()):
            item = grid.itemAt(index)
            row, column, _rows, _columns = grid.getItemPosition(index)
            label = item.widget()
            grid.setAlignment(label, Qt.AlignmentFlag(0))
            label.setAlignment(Qt.AlignmentFlag.AlignTop | Qt.AlignmentFlag.AlignLeft)
            label.setStyleSheet("padding: 6px; border: none; border-right: {}px solid {}; border-bottom: {}px solid {};".format(
                int(column < 2), look["border"], int(row < 8), look["border"]))
        grid.setColumnStretch(2, 1)
        parts_host = QWidget()
        parts_layout = QVBoxLayout(parts_host)
        parts_layout.setContentsMargins(0, 0, 0, 12)
        parts_area = QScrollArea()
        self._parts_area = parts_area
        parts_area.setFrameShape(QFrame.Shape.NoFrame)
        parts_area.setWidgetResizable(True)
        parts_area.setHorizontalScrollBarPolicy(Qt.ScrollBarPolicy.ScrollBarAlwaysOff)
        parts_area.setVerticalScrollBarPolicy(Qt.ScrollBarPolicy.ScrollBarAlwaysOff)
        parts_area.setWidget(parts)
        parts_area.viewport().setAutoFillBackground(False)
        parts.setAutoFillBackground(False)
        parts_area.setFixedHeight(parts.sizeHint().height())
        parts_layout.addWidget(parts_area)
        about_layout.addWidget(parts_host)
        self.tabs.addTab(about, tr(39))
        self._dev_page = None
        if bool(appearance.get("devTab")):
            self._insert_dev_tab()
        window = self.parent()
        if window is not None and hasattr(window, "release_ready"):
            window.release_ready.connect(self._on_release_ready)
        self._sync_update_row()

        buttons = QHBoxLayout()
        ok = QPushButton(tr(43))
        cancel = QPushButton(tr(44))
        self._ok_button = ok
        self._cancel_button = cancel
        ok.clicked.connect(self._accept)
        cancel.clicked.connect(self.reject)
        buttons.addWidget(ok)
        buttons.addWidget(cancel)
        root.addLayout(buttons)

        if getattr(self, "_settings_h_saved", False):
            self._page_h = self._settings_h.value()
        else:
            self._page_h = int(self._saved_dev.get("settings_h", 545))
            if hasattr(self, "_settings_h"):
                self._settings_h.blockSignals(True)
                self._settings_h.setValue(545)
                self._settings_h.blockSignals(False)
        if getattr(self, "_settings_w_saved", False):
            self._page_w = self._settings_w.value()
        else:
            self._page_w = int(self._saved_dev.get("settings_w", 580))
            if hasattr(self, "_settings_w"):
                self._settings_w.blockSignals(True)
                self._settings_w.setValue(580)
                self._settings_w.blockSignals(False)
        kept = []
        for index in range(self.tabs.count()):
            kept.append((self.tabs.tabText(index), self.tabs.widget(index), self.tabs.isTabEnabled(index)))
        while self.tabs.count():
            self.tabs.removeTab(0)
        for title, page, enabled in kept:
            area = self._scroll_page(page)
            self.tabs.addTab(area, title)
            if not enabled:
                self.tabs.setTabEnabled(self.tabs.count() - 1, False)
            if page is self._room_page:
                self._room_page = area
            elif page is self._other_page:
                self._other_page = area
            elif page is self._theme_page:
                self._theme_page = area
            elif page is self._about_page:
                self._about_page = area
            if page is self._dev_page:
                self._dev_page = area
                self.tabs.setTabVisible(self.tabs.indexOf(area), False)
        self.tabs.setCurrentIndex(self._open_page if 0 <= self._open_page < self.tabs.count() else 0)
        root.setSizeConstraint(QLayout.SizeConstraint.SetFixedSize)
        self._apply_settings_edges()
        self._show_slider_numbers()
        self._apply_label_weight()
        self._apply_settings_font()
        hint = self._connect.sizeHint()
        self._connect.setFixedHeight(max(1, int(hint.height() * 0.9)))

    def _scroll_page(self, page):
        gutter = 12
        page.setMinimumWidth(max(1, self._page_w - gutter))
        hint_h = max(page.sizeHint().height(), 1)
        page.setMinimumHeight(hint_h)
        if page in (self._about_content, self._room_page):
            page.setSizePolicy(QSizePolicy.Policy.Preferred, QSizePolicy.Policy.Expanding)
        else:
            page.setMaximumHeight(hint_h)
            page.setSizePolicy(QSizePolicy.Policy.Preferred, QSizePolicy.Policy.Fixed)
        if not page.objectName():
            page.setObjectName("settingspage")
        host = QWidget()
        host.setObjectName("settingshost")
        host.setFixedSize(self._page_w, self._page_h)
        area = QScrollArea(host)
        area.setObjectName("settingscroll")
        area.setGeometry(0, 0, self._page_w - gutter, self._page_h)
        area.setWidgetResizable(True)
        area.setFrameShape(QFrame.Shape.NoFrame)
        area.setHorizontalScrollBarPolicy(Qt.ScrollBarPolicy.ScrollBarAlwaysOff)
        area.setVerticalScrollBarPolicy(Qt.ScrollBarPolicy.ScrollBarAlwaysOff)
        area.setWidget(page)
        area.setAutoFillBackground(False)
        area.viewport().setAutoFillBackground(False)
        page.setAutoFillBackground(False)
        bar = EdgeScroll(Qt.Orientation.Vertical, host)
        bar.attach(area.verticalScrollBar())
        area.viewport().installEventFilter(self)
        host.installEventFilter(self)
        self._scrolls.append((host, area, bar))
        self._place_settings_bar(host, area, bar)
        return host

    def _place_settings_bar(self, host, area, bar):
        bar.setGeometry(area.width() + 1, 8, 3, max(12, area.height() - 16))
        if bar.maximum() <= bar.minimum():
            bar.hide()

    def eventFilter(self, watched, event):
        kind = event.type()
        if kind == QEvent.Type.Wheel and isinstance(watched, (QComboBox, QSpinBox)) and self.isAncestorOf(watched):
            event.ignore()
            area = watched.parentWidget()
            while area is not None and not isinstance(area, QScrollArea):
                area = area.parentWidget()
            if area is not None:
                QApplication.sendEvent(area.viewport(), event)
            return True
        if kind == QEvent.Type.Wheel or kind == QEvent.Type.Resize:
            for host, area, bar in self._scrolls:
                if kind == QEvent.Type.Resize and watched is host:
                    self._place_settings_bar(host, area, bar)
                elif kind == QEvent.Type.Wheel and watched is area.viewport():
                    bar.bump()
        if watched is getattr(self, "_logo", None) and kind == QEvent.Type.MouseButtonPress:
            if event.button() == Qt.MouseButton.LeftButton:
                self._logo_pressed()
                return True
        return super().eventFilter(watched, event)

    def _logo_pressed(self):
        now = time.monotonic()
        if now - self._logo_at > 2:
            self._logo_n = 0
        self._logo_at = now
        self._logo_n += 1
        if self._logo_n < 5:
            return
        self._logo_n = 0
        enabled = self.tabs.indexOf(self._dev_page) < 0
        self._store_dev_tab(enabled)
        if enabled:
            self._insert_dev_tab()
            self.tabs.setCurrentWidget(self._dev_page)
        else:
            self.tabs.setCurrentWidget(self._about_page)
            self._hide_dev_tab()

    def _store_dev_tab(self, enabled):
        window = self.parent()
        if window is None:
            return
        window.app.store.data["appearance"]["devTab"] = bool(enabled)

    def _open_dev(self):
        self.tabs.setCurrentWidget(self._dev_page)
        self._dev_button.setChecked(True)

    def _insert_dev_tab(self):
        if self.tabs.indexOf(self._dev_page) >= 0:
            return
        if self._dev_page is None:
            page = self._build_dev_page()
            self._dev_page = self._scroll_page(page) if self._page_h else page
        self.tabs.addTab(self._dev_page, tr(77))
        self.tabs.setTabVisible(self.tabs.indexOf(self._dev_page), False)
        self._dev_button.show()

    def _hide_dev_tab(self):
        index = self.tabs.indexOf(self._dev_page)
        if index >= 0:
            self.tabs.removeTab(index)
        self._dev_button.hide()

    def _dev_defaults(self):
        return _dev_values(DEFAULTS["appearance"])

    def _dev_seed(self):
        window = self.parent()
        return _dev_values(window.app.store.data["appearance"], window._dev)

    def _build_dev_page(self):
        self._dev_loading = True
        seed = self._dev_seed()
        page = QWidget()
        form = QFormLayout(page)
        form.setRowWrapPolicy(QFormLayout.RowWrapPolicy.WrapLongRows)
        pad = int(seed.get("settings_pad", 23))
        top = int(seed.get("settings_top", 23))
        form.setContentsMargins(pad, top, pad, 12)
        form.setVerticalSpacing(12)
        self._keep_side(form)
        self._name_forms.append(form)
        reset = QPushButton(tr(70))
        export = QPushButton(tr(69))
        reset.clicked.connect(self._reset_dev)
        export.clicked.connect(self._export_dev)
        actions = QWidget()
        action_row = QHBoxLayout(actions)
        action_row.setContentsMargins(0, 0, 0, 0)
        action_row.addWidget(reset, 1)
        action_row.addWidget(export, 1)
        form.addRow(actions)
        self._check_row(form, tr(32), self.fastforward, self.fastforward.sizeHint().height())
        self._check_row(form, tr(33), self.slowdown, self.slowdown.sizeHint().height())
        self._dev_rows = {}
        for key, title in (
            ("ui", tr(78)),
            ("alfa", tr(79)),
            ("titles", tr(80)),
            ("osd", tr(28)),
            ("sub", tr(55)),
        ):
            form.addRow(title, self._dev_font_row(key, seed[key]))
            if key == "titles":
                self.gamma_size = QuietSpin()
                self.gamma_size.setRange(1, 96)
                self.gamma_size.setValue(int(seed.get("gamma", 10)))
                self.gamma_size.valueChanged.connect(self._set_gamma_size)
                form.addRow(tr(81), self.gamma_size)
        self._face_rows = {}
        face = seed.get("face") or self._dev_defaults()["face"]
        for key, title in (
            ("bg", tr(82)),
            ("field", tr(83)),
            ("border", tr(84)),
            ("button", tr(85)),
            ("button_fg", tr(86)),
            ("ready", tr(87)),
            ("away", tr(88)),
            ("locked", tr(89)),
        ):
            form.addRow(title, self._face_row(key, face.get(key) or self._dev_defaults()["face"][key]))
        self._dev_panel = QuietSpin()
        self._dev_panel.setRange(240, 900)
        self._dev_panel.setValue(int(seed["panel"]))
        self._dev_panel.valueChanged.connect(lambda _value: self._push_dev())
        self._dev_bar = QuietSpin()
        self._dev_bar.setRange(36, 160)
        self._dev_bar.setValue(int(seed["bar"]))
        self._dev_bar.valueChanged.connect(lambda _value: self._push_dev())
        form.addRow(tr(90), self._dev_panel)
        self._chat_max = QuietSpin()
        self._chat_max.setRange(0, 2160)
        self._chat_max.setSuffix(" px")
        self._chat_max.setSpecialValueText(tr(109))
        self._chat_max.setValue(int(seed.get("chat_max", 340)))
        self._chat_max.valueChanged.connect(lambda _value: self._push_dev())
        form.addRow(tr(108), self._chat_max)
        self._panel_flags = {}
        look = _palette(self._look_theme, self._look_accent)
        for key, number in (("panel_center", 111), ("panel_drag", 112), ("chapters", 123)):
            box = BoxCheck()
            box.setChecked(bool(seed[key]))
            box.set_colors(look["field"], look["border"], look["on_fg"], look["accent"])
            box.toggled.connect(lambda _value: self._push_dev())
            self._panel_flags[key] = box
            form.addRow(tr(number), box)
        form.addRow(tr(91), self._dev_bar)
        self._bar_min = QuietSpin()
        self._bar_min.setRange(0, 3840)
        self._bar_min.setSuffix(" px")
        self._bar_min.setSpecialValueText(tr(57))
        self._bar_min.setValue(int(seed["bar_min"]))
        self._bar_min.valueChanged.connect(lambda _value: self._push_dev())
        form.addRow(tr(113), self._bar_min)
        self._bar_inset = QuietSpin()
        self._bar_inset.setRange(0, 40)
        self._bar_inset.setSuffix("%")
        self._bar_inset.setValue(int(seed.get("bar_inset", 30)))
        self._bar_inset.valueChanged.connect(lambda _value: self._push_dev())
        form.addRow(tr(92), self._bar_inset)
        self._bar_alpha = self._alpha_spin(seed.get("bar_alpha", 90))
        self._panel_alpha = self._alpha_spin(seed.get("panel_alpha", 90))
        self._osd_alpha = self._alpha_spin(seed.get("osd_alpha", 90))
        form.addRow(tr(93), self._bar_alpha)
        form.addRow(tr(94), self._panel_alpha)
        form.addRow(tr(95), self._osd_alpha)
        saved_h = int(seed.get("settings_h") or 0)
        self._settings_h_saved = saved_h >= 240
        self._settings_h = QuietSpin()
        self._settings_h.setRange(240, 900)
        self._settings_h.setValue(saved_h if self._settings_h_saved else 545)
        self._settings_h.valueChanged.connect(self._set_settings_height)
        form.addRow(tr(96), self._settings_h)
        saved_w = int(seed.get("settings_w") or 0)
        self._settings_w_saved = saved_w >= 360
        self._settings_w = QuietSpin()
        self._settings_w.setRange(360, 1100)
        self._settings_w.setValue(saved_w if self._settings_w_saved else 580)
        self._settings_w.valueChanged.connect(self._set_settings_width)
        form.addRow(tr(97), self._settings_w)
        self._settings_pad = QuietSpin()
        self._settings_pad.setRange(0, 160)
        self._settings_pad.setValue(pad)
        self._settings_pad.valueChanged.connect(self._set_settings_pad)
        form.addRow(tr(98), self._settings_pad)
        self._settings_top = QuietSpin()
        self._settings_top.setRange(0, 160)
        self._settings_top.setValue(top)
        self._settings_top.valueChanged.connect(self._set_settings_top)
        form.addRow(tr(99), self._settings_top)
        look = _palette(self._look_theme, self._look_accent)
        self._slider_numbers = BoxCheck()
        self._slider_numbers.setChecked(bool(seed.get("slider_numbers", False)))
        self._slider_numbers.set_colors(look["field"], look["border"], look["on_fg"], look["accent"])
        self._slider_numbers.toggled.connect(lambda _value: self._toggle_slider_numbers())
        form.addRow(tr(100), self._slider_numbers)
        self._label_bold = BoxCheck()
        self._label_bold.setChecked(bool(seed.get("bold_names", False)))
        self._label_bold.set_colors(look["field"], look["border"], look["on_fg"], look["accent"])
        self._label_bold.toggled.connect(lambda _value: self._toggle_label_bold())
        form.addRow(tr(101), self._label_bold)
        if self._slider_numbers.isChecked():
            self._show_slider_numbers()
        if self._label_bold.isChecked():
            self._apply_label_weight()
        self._bar_buttons = {}
        buttons = QWidget()
        button_row = QHBoxLayout(buttons)
        button_row.setContentsMargins(0, 0, 0, 0)
        flags = seed.get("bar_buttons") or {}
        look = _palette(self._look_theme, self._look_accent)
        for key, title in (
            ("play", tr(102)),
            ("ready", tr(87)),
            ("volume", tr(103)),
            ("tracks", tr(12)),
            ("chat", tr(3)),
            ("room", tr(16)),
        ):
            box = BoxCheck()
            box.setChecked(bool(flags.get(key, True)))
            box.set_colors(look["field"], look["border"], look["on_fg"], look["accent"])
            box.toggled.connect(lambda _value: self._push_dev())
            self._bar_buttons[key] = box
            button_row.addWidget(box)
            button_row.addWidget(QLabel(title))
        button_row.addStretch(1)
        form.addRow(tr(104), buttons)
        self._dev_last = self._dev_spec()
        self._dev_loading = False
        if self._scrolls:
            self._apply_settings_edges()
        return page

    def _dev_font_row(self, key, seed):
        host = QWidget()
        row = QHBoxLayout(host)
        row.setContentsMargins(0, 0, 0, 0)
        size = QuietSpin()
        size.setRange(1, 96)
        size.setValue(int(seed["size"]))
        bold = BoxCheck()
        bold.setChecked(bool(seed["bold"]))
        family = QFontComboBox()
        family.setCurrentFont(QFont(str(seed["family"])))
        family.setMaximumWidth(180)
        dark = self._dev_swatch(seed.get("dark") or seed.get("color") or "#F3EFE6", tr(23))
        light = self._dev_swatch(seed.get("light") or seed.get("color") or "#1A1A1A", tr(24))
        look = _palette(self._look_theme, self._look_accent)
        bold.set_colors(look["field"], look["border"], look["on_fg"], look["accent"])
        size.valueChanged.connect(lambda _value: self._push_dev())
        bold.toggled.connect(lambda _value: self._push_dev())
        family.currentFontChanged.connect(lambda _value: self._push_dev())
        row.addWidget(size)
        row.addWidget(bold)
        row.addWidget(family, 1)
        row.addWidget(QLabel(tr(23)))
        row.addWidget(dark)
        row.addWidget(QLabel(tr(24)))
        row.addWidget(light)
        self._dev_rows[key] = {
            "size": size,
            "bold": bold,
            "family": family,
            "dark": dark,
            "light": light,
        }
        return host

    def _face_row(self, key, seed):
        host = QWidget()
        row = QHBoxLayout(host)
        row.setContentsMargins(0, 0, 0, 0)
        dark = self._dev_swatch(seed.get("dark") or "#000000", tr(23))
        light = self._dev_swatch(seed.get("light") or "#FFFFFF", tr(24))
        row.addWidget(QLabel(tr(23)))
        row.addWidget(dark)
        row.addWidget(QLabel(tr(24)))
        row.addWidget(light)
        row.addStretch(1)
        self._face_rows[key] = {"dark": dark, "light": light}
        return host

    def _alpha_spin(self, value):
        spin = QuietSpin()
        spin.setRange(0, 100)
        spin.setSuffix("%")
        spin.setValue(int(value))
        spin.valueChanged.connect(lambda _value: self._push_dev())
        return spin

    def _dev_swatch(self, color, title):
        button = RoundSwatch()
        button.set_color(hex_color(color, "#FFFFFF"))
        button.clicked.connect(lambda: self._pick_dev(button, title))
        return button

    def _pick_dev(self, button, title):
        dialog = ColorPick(button._color.name(), title, self)
        if dialog.exec() == QDialog.DialogCode.Accepted and dialog.picked:
            button.set_color(dialog.picked)
            self._push_dev()

    def _fill_dev(self, seed):
        self._dev_loading = True
        widgets = [
            self._dev_panel,
            self._dev_bar,
            self._chat_max,
            self._bar_min,
            self._bar_inset,
            self._bar_alpha,
            self._panel_alpha,
            self._osd_alpha,
            self._settings_h,
            self._settings_w,
            self._settings_pad,
            self._settings_top,
            self._slider_numbers,
            self._label_bold,
            self.gamma_size,
        ]
        widgets.extend(self._bar_buttons.values())
        widgets.extend(self._panel_flags.values())
        for row in self._dev_rows.values():
            widgets.extend((row["size"], row["bold"], row["family"]))
        for widget in widgets:
            widget.blockSignals(True)
        for key, row in self._dev_rows.items():
            item = seed[key]
            row["size"].setValue(int(item["size"]))
            row["bold"].setChecked(bool(item["bold"]))
            row["family"].setCurrentFont(QFont(str(item["family"])))
            row["dark"].set_color(hex_color(item.get("dark") or item.get("color"), "#F3EFE6"))
            row["light"].set_color(hex_color(item.get("light") or item.get("color"), "#1A1A1A"))
        face = seed.get("face") or {}
        for key, row in self._face_rows.items():
            item = face.get(key) or {}
            row["dark"].set_color(hex_color(item.get("dark"), "#000000"))
            row["light"].set_color(hex_color(item.get("light"), "#FFFFFF"))
        self._dev_panel.setValue(int(seed["panel"]))
        self._dev_bar.setValue(int(seed["bar"]))
        self._chat_max.setValue(int(seed.get("chat_max", 340)))
        self._bar_min.setValue(int(seed["bar_min"]))
        for key, box in self._panel_flags.items():
            box.setChecked(bool(seed[key]))
        self._bar_inset.setValue(int(seed.get("bar_inset", 30)))
        self._bar_alpha.setValue(int(seed.get("bar_alpha", 90)))
        self._panel_alpha.setValue(int(seed.get("panel_alpha", 90)))
        self._osd_alpha.setValue(int(seed.get("osd_alpha", 90)))
        self._settings_h.setValue(int(seed.get("settings_h") or 545))
        self._settings_w.setValue(int(seed.get("settings_w") or self._settings_w.value()))
        self._settings_pad.setValue(int(seed.get("settings_pad", 23)))
        self._settings_top.setValue(int(seed.get("settings_top", 23)))
        self._slider_numbers.setChecked(bool(seed.get("slider_numbers", False)))
        self._label_bold.setChecked(bool(seed.get("bold_names", False)))
        self.gamma_size.setValue(int(seed.get("gamma", 10)))
        flags = seed.get("bar_buttons") or {}
        for key, box in self._bar_buttons.items():
            box.setChecked(bool(flags.get(key, True)))
        for widget in widgets:
            widget.blockSignals(False)
        if getattr(self, "_scrolls", None):
            self._set_settings_height(self._settings_h.value())
            self._set_settings_width(self._settings_w.value())
            self._apply_settings_edges()
        self._show_slider_numbers()
        self._apply_label_weight()
        self._dev_last = self._dev_spec()
        self._dev_loading = False

    def _persist_reset(self, appearance):
        window = self.parent()
        store = window.app.store
        live = store.data["appearance"]
        try:
            store.data["appearance"] = deepcopy(appearance)
            window.app.on_command({"c": "appearance", **appearance})
            self._theme_before = deepcopy(store.data["appearance"])
        finally:
            store.data["appearance"] = live
        self._dev_before = deepcopy(self._theme_before["dev"])
        self._saved_dev = deepcopy(self._dev_before)
        self._panel_before = _dev_values(self._theme_before, self._dev_before)["panel"]
        self._position_before = None

    def _reset_dev(self):
        window = self.parent()
        saved = deepcopy(self._theme_before)
        saved.update(dev={}, devTab=bool(window.app.store.data["appearance"].get("devTab")))
        for box, key in ((self.fastforward, "fastforwardOnDesync"), (self.slowdown, "slowOnDesync")):
            saved[key] = DEFAULTS["appearance"][key]
            box.setChecked(saved[key])
            window.app.store.data["appearance"][key] = saved[key]
        self._persist_reset(saved)
        window.app.store.data["appearance"]["dev"] = {}
        window.apply_dev({})
        window._reset_panel_position()
        self._fill_dev(self._dev_seed())
        self._apply_room_lock()
        self._apply_settings_font()

    def _dev_spec(self):
        spec = {
            "panel": self._dev_panel.value(),
            "bar": self._dev_bar.value(),
            "chat_max": self._chat_max.value(),
            "bar_min": self._bar_min.value(),
            **{key: box.isChecked() for key, box in self._panel_flags.items()},
            "bar_alpha": self._bar_alpha.value(),
            "panel_alpha": self._panel_alpha.value(),
            "osd_alpha": self._osd_alpha.value(),
            "bar_inset": self._bar_inset.value(),
            "settings_h": self._settings_h.value(),
            "settings_w": self._settings_w.value(),
            "settings_pad": self._settings_pad.value(),
            "settings_top": self._settings_top.value(),
            "slider_numbers": self._slider_numbers.isChecked(),
            "bold_names": self._label_bold.isChecked(),
            "gamma": self.gamma_size.value(),
            "bar_buttons": {key: box.isChecked() for key, box in self._bar_buttons.items()},
            "face": {},
        }
        for key, row in self._dev_rows.items():
            spec[key] = {
                "size": row["size"].value(),
                "bold": row["bold"].isChecked(),
                "family": row["family"].currentFont().family(),
                "dark": row["dark"]._color.name().upper(),
                "light": row["light"]._color.name().upper(),
            }
        for key, row in self._face_rows.items():
            spec["face"][key] = {
                "dark": row["dark"]._color.name().upper(),
                "light": row["light"]._color.name().upper(),
            }
        return spec

    def _push_dev(self):
        window = self.parent()
        if window is None or self._dev_loading or not hasattr(self, "_bar_buttons"):
            return
        spec = self._dev_spec()
        defaults = _dev_values(window.app.store.data["appearance"])
        window.apply_dev(_dev_edits(self._dev_last, spec, window._dev, defaults))
        self._dev_last = spec
        self._apply_room_lock()
        self._apply_label_weight()
        self._apply_settings_font()

    def _set_gamma_size(self, size):
        if self._dev_loading:
            return
        if size == 10:
            self.parent()._dev.pop("gamma", None)
        else:
            self.parent()._dev["gamma"] = int(size)
        self._dev_last["gamma"] = int(size)
        self._apply_settings_font()

    def _apply_settings_font(self):
        size = int(self.parent()._dev.get("gamma", 10))
        font = self.font()
        font.setPointSize(size)
        self.setFont(font)
        self.setStyleSheet("QDialog#settings, QDialog#settings QWidget { font-size: %dpt; }" % size)
        self.ensurePolished()
        for combo in self.findChildren(QComboBox):
            self._style_popup(combo)
        row_h = max(self.theme.sizeHint().height(), QFontMetrics(font).height() + 14)
        for field in self._theme_fields:
            field.setFixedHeight(row_h)
        for scale in (self.chat_size, self.ui_size, self.sub_size):
            scale._base_h = row_h
        self._show_slider_numbers()
        self._fit_settings_pages()

    def _reset_standard(self):
        defaults = deepcopy(DEFAULTS["appearance"])
        defaults["language"] = "System"
        self._theme_timer.stop()
        combos = ((self.theme, "theme"), (self.style_pick, "style"),
                  (self.sub_font, "subFont"), (self.language, "language"),
                  (self.overlay, "volumeOverlay"), (self.main_panel, "mainPanel"),
                  (self.youtube_quality, "youtubeQuality"))
        scales = ((self.chat_size, "chatFontSize"), (self.ui_size, "uiFontSize"),
                  (self.sub_size, "subFontSize"))
        boxes = ((self.autoplay, "autoplayNext"), (self.fastforward, "fastforwardOnDesync"),
                 (self.slowdown, "slowOnDesync"), (self.check_updates, "checkUpdates"),
                 (self.debug_mode, "debugMode"))
        for widget, key in combos + scales + boxes:
            widget.blockSignals(True)
            value = defaults[key]
            if isinstance(widget, QComboBox):
                widget.setCurrentIndex(max(0, widget.findData(value)))
            elif isinstance(widget, QCheckBox):
                widget.setChecked(value)
            else:
                widget.setValue(value)
            widget.blockSignals(False)
        for widget, key in ((self.accent, "accentColor"), (self.accent2, "accentColor2"),
                            (self.sub_color, "subColor")):
            widget.set_color(defaults[key])
        self._kept_chat = defaults["chatColor"]
        self.volume_max = defaults["volumeMax"]
        self._show_volume_max()
        window = self.parent()
        window.app.store.data["appearance"] = defaults
        self._persist_reset(defaults)
        window.apply_dev({})
        window._reset_panel_position()
        if hasattr(self, "_dev_rows"):
            self._fill_dev(self._dev_seed())
        else:
            self._dev_loading = True
            self._set_settings_height(545)
            self._set_settings_width(580)
            self._dev_loading = False
            self._apply_settings_edges()
        self._hide_dev_tab()
        self._sync_debug_button()
        if hasattr(window, "_apply_debug_mode"):
            window._apply_debug_mode(False)
        window._apply_volume_max()
        window._apply_youtube_quality()
        window._retranslate()
        self._retranslate()
        self._apply_room_lock()
        self._apply_settings_font()
        self._sync_update_row()

    def _export_dev(self):
        spec = self._dev_spec()
        lines = []
        lines.append("gamma.size={}".format(spec["gamma"]))
        for key in ("ui", "alfa", "osd", "sub", "titles"):
            row = spec[key]
            lines.append("{}.size={}".format(key, row["size"]))
            lines.append("{}.bold={}".format(key, "yes" if row["bold"] else "no"))
            lines.append("{}.family={}".format(key, row["family"]))
            lines.append("{}.color.dark={}".format(key, row["dark"]))
            lines.append("{}.color.light={}".format(key, row["light"]))
        for key, row in spec["face"].items():
            lines.append("face.{}.dark={}".format(key, row["dark"]))
            lines.append("face.{}.light={}".format(key, row["light"]))
        lines.append("panel.width={}".format(spec["panel"]))
        lines.append("chat.max-height={}".format(spec["chat_max"]))
        lines.append("panel.center={}".format("yes" if spec["panel_center"] else "no"))
        lines.append("panel.drag={}".format("yes" if spec["panel_drag"] else "no"))
        lines.append("bar.min-width={}".format(spec["bar_min"]))
        lines.append("bar.height={}".format(spec["bar"]))
        lines.append("bar.alpha={}".format(spec["bar_alpha"]))
        lines.append("panel.alpha={}".format(spec["panel_alpha"]))
        lines.append("osd.alpha={}".format(spec["osd_alpha"]))
        lines.append("bar.inset={}".format(spec["bar_inset"]))
        for key, shown in spec["bar_buttons"].items():
            lines.append("bar.button.{}={}".format(key, "yes" if shown else "no"))
        for name in ("settings_h", "settings_w", "settings_pad", "settings_top"):
            lines.append(f"{name}={spec[name]}")
        for name in ("slider_numbers", "bold_names", "chapters"):
            lines.append(f"{name}={'yes' if spec[name] else 'no'}")
        path, _chosen = QFileDialog.getSaveFileName(self, tr(69), "yucha-dev.txt", "{} (*.txt)".format(tr(107)))
        if not path:
            return
        try:
            Path(path).write_text("\n".join(lines) + "\n", encoding="utf-8")
        except OSError:
            QMessageBox.warning(self, tr(69), tr_error(168))

    def _sync_update_row(self):
        if UPDATE_CHANNEL == "draft":
            self.update_group.hide()
            return
        auto = self.check_updates.isChecked()
        self.update_button.setVisible(not auto)
        self.download_button.hide()
        if not auto:
            self.update_note.setText("")
            return
        window = self.parent()
        state = getattr(window, "_release", None) if window is not None else None
        if state and state.get("done"):
            token = "fail" if state.get("error") else (state.get("version") or "")
            self._show_release(token)
            return
        if window is not None and getattr(window, "_release_running", False):
            self.update_note.setText("")
            return
        self.update_note.setText("")
        self._check_release()

    def _on_release_ready(self):
        if not self.check_updates.isChecked():
            return
        state = getattr(self.parent(), "_release", None) or {}
        token = "fail" if state.get("error") else (state.get("version") or "")
        self._show_release(token)

    def _open_release(self):
        version = self._download_version
        if not version:
            return
        QDesktopServices.openUrl(QUrl("https://github.com/yrmuq/yucha/releases/tag/v" + version))

    def _check_release(self):
        if UPDATE_CHANNEL == "draft" or self._checking:
            return
        self._checking = True
        self.update_button.setEnabled(False)
        self.update_note.setText("")
        app = getattr(self.parent(), "app", None)
        manager = getattr(app, "proxy", None)
        threading.Thread(target=self._load_release, args=(manager,), daemon=True).start()

    def _load_release(self, manager=None):
        try:
            found = fetch_newer_stable(__version__, proxy_url=_proxy_url(manager))
            token = found or ""
        except Exception:
            token = "fail"
        try:
            self.release_text.emit(token)
        except RuntimeError:
            pass

    def _show_release(self, token):
        self._checking = False
        self.update_button.setEnabled(True)
        if token == "fail":
            self.update_note.setTextFormat(Qt.TextFormat.PlainText)
            self.update_note.setText(tr_error(167))
            self.download_button.hide()
            return
        if token:
            self._download_version = token
            self.update_note.setTextFormat(Qt.TextFormat.PlainText)
            self.update_note.setText(trf(64, token))
            self.download_button.show()
            return
        self.update_note.setTextFormat(Qt.TextFormat.RichText)
        self.update_note.setText(
            '<span style="color: #3EAD62;">✓ {}</span>'.format(html.escape(tr(63)))
        )
        self.download_button.hide()

    def _connect_now(self):
        self.wants_connect = True
        self._accept()

    def _accept(self):
        from yucha.configstore import port_number
        raw_port = self.port.text().strip()
        if raw_port and port_number(raw_port) is None:
            self.port_error.setText(tr_error(45))
            self.port_error.show()
            return
        self.port_error.hide()
        if self._theme_timer.isActive():
            self._theme_timer.stop()
            self._flush_theme()
        if hasattr(self, "_dev_rows"):
            window = self.parent()
            window._dev = _dev_edits(self._dev_last, self._dev_spec(), window._dev,
                                     _dev_values(window.app.store.data["appearance"]))
        color = self._kept_chat
        accent = hex_color(self.accent._color.name(), "#9A3A52")
        accent2 = hex_color(self.accent2._color.name(), "#1F6A8A")
        self.appearance = {
            "theme": self.theme.currentData(),
            "chatColor": color,
            "accentColor": accent,
            "accentColor2": accent2,
            "chatFontSize": self.chat_size.value(),
            "uiFontSize": self.ui_size.value(),
            "subFont": font_name(self.sub_font.currentData()),
            "subFontSize": self.sub_size.value(),
            "subColor": hex_color(self.sub_color._color.name(), "#FFFFFF"),
            "autoplayNext": self.autoplay.isChecked(),
            "fastforwardOnDesync": self.fastforward.isChecked(),
            "slowOnDesync": self.slowdown.isChecked(),
            "volumeMax": self.volume_max,
            "volumeOverlay": self.overlay.currentData() or "horizontal",
            "mainPanel": self.main_panel.currentData() or "right",
            "language": self.language.currentData() or "English",
            "youtubeQuality": self.youtube_quality.currentData(),
            "checkUpdates": self.check_updates.isChecked(),
            "debugMode": self.debug_mode.isChecked(),
            "style": self.style_pick.currentData() or "modern",
            "dev": deepcopy(self.parent()._dev),
            "devTab": bool(self.parent().app.store.data["appearance"].get("devTab")),
        }
        self.connection = {
            "host": self.host.text(),
            "port": self.port.text(),
            "name": self.name.text(),
            "password": self.password.text(),
            "room": self.room_name.text(),
        }
        self.accept()

    def _swatch(self, value, default):
        button = RoundSwatch()
        button.set_color(hex_color(value, default))
        button.clicked.connect(lambda: self._pick_swatch(button, default))
        return button

    def _pick_swatch(self, button, default):
        dialog = ColorPick(hex_color(button._color.name(), default), "", self)
        if dialog.exec() == QDialog.DialogCode.Accepted and dialog.picked:
            button.set_color(dialog.picked)
            self._preview_theme()

    def _keep_side(self, layout):
        self._side_layouts.append((layout, layout.contentsMargins().bottom()))

    def _apply_settings_edges(self):
        pad = self._settings_pad.value() if hasattr(self, "_settings_pad") else self._saved_dev.get("settings_pad", 23)
        top = self._settings_top.value() if hasattr(self, "_settings_top") else self._saved_dev.get("settings_top", 23)
        for layout, bottom in self._side_layouts:
            layout.setContentsMargins(int(pad), int(top), int(pad), int(bottom))
        self._fit_settings_pages()

    def _fit_settings_pages(self):
        area = self._parts_area
        parts = area.widget()
        area.setFixedHeight(max(parts.sizeHint().height(), parts.heightForWidth(max(520, area.viewport().width()))))
        for _host, area, _bar in self._scrolls:
            page = area.widget()
            page.setMinimumHeight(0)
            page.setMaximumHeight(16777215)
            page.layout().invalidate()
            height = max(1, page.sizeHint().height(), page.heightForWidth(area.viewport().width()))
            if page in (self._about_content, self._room_page):
                page.setMinimumHeight(height)
            else:
                page.setFixedHeight(height)

    def _set_settings_pad(self, _pad):
        self._apply_settings_edges()
        self._push_dev()

    def _set_settings_top(self, _top):
        self._apply_settings_edges()
        self._push_dev()

    def _connect_youtube(self):
        dialog = YouTubeConnect(self)
        proxy_mgr = getattr(self.parent().app, "proxy", None) if self.parent() is not None else None
        dialog.changed.connect(lambda: self._on_youtube_cookies_changed(_proxy_url(proxy_mgr)))
        try:
            dialog.exec()
        finally:
            dialog.deleteLater()

    def _on_youtube_cookies_changed(self, proxy_url):
        window = self.parent()
        if window is None:
            return
        window._apply_proxy_options(proxy_url)
        resolver = getattr(window.app, "resolver", None)
        if resolver is not None:
            resolver.invalidate()

    def _sync_debug_button(self):
        other_form = self._other_form
        checked = self.debug_mode.isChecked()
        in_form = other_form.indexOf(self.download_logs) >= 0
        if checked and not in_form:
            reset_idx, _ = other_form.getWidgetPosition(self.reset_other)
            other_form.insertRow(max(0, reset_idx), self.download_logs)
        elif not checked and in_form:
            other_form.takeRow(self.download_logs)
        self.download_logs.setVisible(checked)

    def _on_debug_toggled(self, checked):
        self._sync_debug_button()
        self._fit_settings_pages()
        window = self.parent()
        if window is not None and hasattr(window, "_apply_debug_mode"):
            window._apply_debug_mode(bool(checked))

    def _download_logs(self):
        folder = QFileDialog.getExistingDirectory(self, tr(198))
        if not folder:
            return
        window = self.parent()
        app = getattr(window, "app", None) if window is not None else None
        try:
            saved = diag.export_to_dir(folder, app=app, window=window)
        except OSError as exc:
            QMessageBox.warning(self, tr(197), tr_error(200, str(exc)))
            return
        QMessageBox.information(self, tr(197), trf(199, str(saved)))

    def _connect_proxy(self):
        window = self.parent()
        if window is not None and hasattr(window, "_open_proxy"):
            window._open_proxy(self)

    def _edit_room(self):
        window = self.parent()
        connected = bool(window is not None and getattr(window, "_connected", False))
        if not connected:
            self._room_editing = True
        else:
            self._room_editing = not self._room_editing
        self._apply_room_lock()

    def _show_slider_numbers(self):
        shown = self._slider_numbers.isChecked() if hasattr(self, "_slider_numbers") else self._saved_dev.get("slider_numbers", False)
        for scale in (self.chat_size, self.ui_size, self.sub_size):
            scale.set_numbers(shown)

    def _toggle_slider_numbers(self):
        self._show_slider_numbers()
        self._push_dev()

    def _apply_label_weight(self):
        bold = self._label_bold.isChecked() if hasattr(self, "_label_bold") else self._saved_dev.get("bold_names", False)
        for form in self._name_forms:
            for row in range(form.rowCount()):
                item = form.itemAt(row, QFormLayout.ItemRole.LabelRole)
                if item is None:
                    continue
                widget = item.widget()
                if not isinstance(widget, QLabel):
                    continue
                font = widget.font()
                font.setBold(bold)
                widget.setFont(font)
                widget.setStyleSheet("font-weight: {};".format(700 if bold else 400))

    def _toggle_label_bold(self):
        self._apply_label_weight()
        self._push_dev()

    def _locked_color(self):
        theme = self._look_theme
        window = self.parent()
        if window is not None:
            theme = _shown_theme(window.app.store.data["appearance"].get("theme"))
        row = (window._dev.get("face") or {}).get("locked", {}) if window is not None else {}
        if hasattr(self, "_face_rows"):
            picked = self._face_rows.get("locked")
            if picked:
                row = {
                    "dark": picked["dark"]._color.name(),
                    "light": picked["light"]._color.name(),
                }
        ink = _dev_ink(row, theme)
        if ink:
            return ink
        return "#E4E0D8" if theme == "light" else "#2A2D36"

    def _apply_room_lock(self):
        if not hasattr(self, "_room_fields"):
            return
        window = self.parent()
        connected = bool(window is not None and getattr(window, "_connected", False))
        locked = connected and not self._room_editing
        color = self._locked_color()
        for field in self._room_fields:
            field.setReadOnly(locked)
            if locked:
                field.setStyleSheet("QLineEdit {{ background: {}; }}".format(color))
            else:
                field.setStyleSheet("")

    def _set_settings_height(self, height):
        self._page_h = max(240, int(height))
        gutter = 12
        for host, area, bar in getattr(self, "_scrolls", []):
            host.setFixedSize(self._page_w, self._page_h)
            area.setGeometry(0, 0, max(1, self._page_w - gutter), self._page_h)
            self._place_settings_bar(host, area, bar)
        if getattr(self, "_scrolls", None):
            self.adjustSize()
        self._push_dev()

    def _set_settings_width(self, width):
        self._page_w = max(360, int(width))
        gutter = 12
        for host, area, bar in getattr(self, "_scrolls", []):
            page = area.widget()
            if page is not None:
                page.setMinimumWidth(max(1, self._page_w - gutter))
            host.setFixedSize(self._page_w, self._page_h)
            area.setGeometry(0, 0, max(1, self._page_w - gutter), self._page_h)
            self._place_settings_bar(host, area, bar)
        if getattr(self, "_scrolls", None):
            self.adjustSize()
        self._push_dev()

    def _queue_theme(self, light):
        self._theme_light = bool(light)
        self._theme_timer.start()

    def _flush_theme(self):
        self._push_theme(self._theme_light)

    def _preview_theme(self):
        self._theme_timer.stop()
        self._push_theme(False)

    def _push_theme(self, light, sync_dev=True):
        window = self.parent()
        if window is None or not hasattr(window, "apply_theme"):
            return
        look = window.app.store.data["appearance"]
        before = dict(look)
        look["mainPanel"] = self.main_panel.currentData() or "right"
        if before.get("mainPanel", "right") != look["mainPanel"]:
            window._panel_pos = None
        look["theme"] = self.theme.currentData()
        look["style"] = self.style_pick.currentData() or "modern"
        look["accentColor"] = hex_color(self.accent._color.name(), "#9A3A52")
        look["accentColor2"] = hex_color(self.accent2._color.name(), "#1F6A8A")
        look["chatFontSize"] = self.chat_size.value()
        look["uiFontSize"] = self.ui_size.value()
        look["subFont"] = font_name(self.sub_font.currentData())
        look["subFontSize"] = self.sub_size.value()
        look["subColor"] = hex_color(self.sub_color._color.name(), "#FFFFFF")
        if sync_dev:
            changed = (("ui", "uiFontSize", ("size",)), ("osd", "chatFontSize", ("size",)),
                       ("sub", "subFontSize", ("size",)), ("sub", "subFont", ("family",)),
                       ("sub", "subColor", ("dark", "light")))
            for key, setting, fields in changed:
                if before.get(setting) != look[setting]:
                    row = window._dev.get(key, {})
                    for field in fields:
                        row.pop(field, None)
                    if not row:
                        window._dev.pop(key, None)
            if hasattr(self, "_dev_rows"):
                self._fill_dev(self._dev_seed())
        self._theme_dirty = True
        window.apply_theme()
        self._apply_settings_font()

    def reject(self):
        self._theme_timer.stop()
        window = self.parent()
        if window is not None and hasattr(window, "apply_theme"):
            window.app.store.data["appearance"] = deepcopy(self._theme_before)
            window._dev = deepcopy(self._dev_before)
            window._bar_h = int(window._dev.get("bar", BAR_HEIGHT))
            window._panel_width = self._panel_before
            window._panel_pos = deepcopy(self._position_before)
            if hasattr(window, "_apply_debug_mode"):
                window._apply_debug_mode(bool(self._theme_before.get("debugMode", False)))
            window.apply_theme()
            window._place_overlays()
        super().reject()

    def _color_row(self, value, default, title):
        edit = QLineEdit(hex_color(value, default))
        button = RoundSwatch()

        def paint():
            button.set_color(hex_color(edit.text(), default))

        paint()
        edit.textChanged.connect(lambda _text: paint())
        button.clicked.connect(lambda: self._pick_color(edit, default, title))
        host = QWidget()
        row = QHBoxLayout(host)
        row.setContentsMargins(0, 0, 0, 0)
        row.setSpacing(8)
        row.addWidget(edit, 1)
        row.addWidget(button)
        return edit, host

    def _pick_color(self, edit, default, title):
        dialog = ColorPick(hex_color(edit.text(), default), title, self)
        if dialog.exec() == QDialog.DialogCode.Accepted and dialog.picked:
            edit.setText(dialog.picked)

    def _tag_row(self, form, field, number):
        label = form.labelForField(field)
        if label is not None:
            self._tr_rows.append((label, number))

    def _tag_rows(self, form, pairs):
        for field, number in pairs:
            self._tag_row(form, field, number)

    def _retranslate(self):
        self.setWindowTitle(tr(15))
        self._dev_button.setText(tr(77))
        self._ok_button.setText(tr(43))
        self._cancel_button.setText(tr(44))
        self._connect.setText(tr(21))
        self.youtube_connect.setText(tr(124))
        self.proxy_connect.setText(tr(178))
        self.download_logs.setText(tr(197))
        self.reset_other.setText(tr(70))
        self.update_button.setText(tr(62))
        self.download_button.setText(tr(68))
        for page, number in ((self._room_page, 16), (self._other_page, 30),
                             (self._theme_page, 22), (self._about_page, 39),
                             (self._dev_page, 77)):
            if page is not None:
                index = self.tabs.indexOf(page)
                if index >= 0:
                    self.tabs.setTabText(index, tr(number))
        for label, number in self._tr_rows:
            label.setText(tr(number))
        for combo, labels in (
            (self.theme, {"auto": 143, "dark": 23, "light": 24}),
            (self.style_pick, {"classic": 72, "modern": 73}),
            (self.overlay, {"horizontal": 36, "vertical": 37}),
            (self.main_panel, {"right": 116, "left": 117}),
            (self.language, {"System": 143, "English": 105, "Russian": 106}),
        ):
            for index in range(combo.count()):
                number = labels.get(combo.itemData(index))
                if number is not None:
                    combo.setItemText(index, tr(number))
        if self._download_version:
            self.update_note.setText(trf(64, self._download_version))
        elif self.update_note.text() and not self._checking:
            self._sync_update_row()
        self._fit_settings_pages()

    def _check_row(self, form, text, box, height):
        host = QWidget()
        host.setMinimumHeight(height)
        row = QHBoxLayout(host)
        row.setContentsMargins(0, 0, 0, 0)
        row.addStretch(1)
        row.addWidget(box)
        form.addRow(text, host)
        return host

    def _style_popup(self, combo):
        window = self.parent()
        look = window.app.store.data["appearance"]
        theme = _shown_theme(look.get("theme"))
        page = _palette(theme, look.get("accentColor"))
        page.update(window._face_paint(theme))
        view = combo.view()
        palette = view.palette()
        for role, key in ((QPalette.ColorRole.Window, "field"),
                          (QPalette.ColorRole.Base, "field"),
                          (QPalette.ColorRole.WindowText, "fg"),
                          (QPalette.ColorRole.Text, "fg"),
                          (QPalette.ColorRole.Highlight, "accent"),
                          (QPalette.ColorRole.HighlightedText, "on_fg")):
            palette.setColor(role, QColor(page[key]))
        # The popup frame paints the margins above and below the item view.
        popup = view.window()
        popup.setPalette(palette)
        popup.setObjectName("settingspopup")
        popup.setStyleSheet("QFrame#settingspopup {{ background: {}; border: 1px solid {}; }}".format(
            page["field"], page["border"]
        ))
        popup.setAutoFillBackground(True)
        view.setPalette(palette)

    def _nudge_volume_max(self, delta):
        self.volume_max = _volume_limit(self.volume_max + int(delta))
        self._show_volume_max()

    def _show_volume_max(self):
        self.vol_read.setText("{}%".format(self.volume_max))
        self.vol_down.setEnabled(self.volume_max > 100)
        self.vol_up.setEnabled(self.volume_max < VOLUME_MAX)


class PipWindow(QWidget):
    def __init__(self, owner):
        # shortcut: native Wayland stacking follows the compositor until Qt exposes a PiP protocol.
        super().__init__(None, Qt.WindowType.Window | Qt.WindowType.FramelessWindowHint |
                         Qt.WindowType.WindowStaysOnTopHint)
        self.owner = owner
        self.setObjectName("pipwindow")
        self.setWindowTitle(APP_NAME + " — " + tr(159))
        self.setMinimumSize(320, 180)
        layout = QVBoxLayout(self)
        layout.setContentsMargins(0, 0, 0, 0)
        self.controls = QWidget(self)
        self.controls.setObjectName("bar")
        owner._overlay(self.controls)
        buttons = QHBoxLayout(self.controls)
        buttons.setContentsMargins(6, 6, 6, 6)
        self.play = IconButton("play")
        self.play.clicked.connect(owner._toggle_pause)
        self.back = IconButton("seek_back")
        self.back.clicked.connect(lambda: owner._seek_by(-10))
        self.forward = IconButton("seek_forward")
        self.forward.clicked.connect(lambda: owner._seek_by(10))
        self.return_button = IconButton("arrow_up")
        self.return_button.setToolTip(tr(158))
        self.return_button.setAccessibleName(tr(158))
        for button, phrase in ((self.back, 162), (self.forward, 163)):
            button.setToolTip(tr(phrase))
            button.setAccessibleName(tr(phrase))
        self.return_button.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.return_button.clicked.connect(owner._leave_pip)
        buttons.addWidget(self.play)
        buttons.addWidget(self.back)
        buttons.addWidget(self.forward)
        buttons.addWidget(self.return_button)
        self.close_button = QPushButton("×", self)
        self.close_button.setFixedSize(28, 28)
        self.close_button.setStyleSheet("padding: 0; border-radius: 14px;")
        self.close_button.setToolTip(tr(140))
        self.close_button.setAccessibleName(tr(140))
        self.close_button.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.close_button.clicked.connect(self.close)
        self.progress = SeekBar(Qt.Orientation.Horizontal)
        self.progress.setParent(self)
        self.progress.setRange(0, SEEK_STEPS)
        self.progress.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.progress.setEnabled(False)
        self.progress.setToolTip(tr(164))
        self.progress.setAccessibleName(tr(164))
        self.progress.sliderReleased.connect(lambda: owner._seek_released(self.progress))
        self._hide_timer = QTimer(self)
        self._hide_timer.setSingleShot(True)
        self._hide_timer.setInterval(3000)
        self._hide_timer.timeout.connect(self.hide_controls)
        self._drag_start = None
        self._drag_rect = None
        self._resize_edges = Qt.Edge(0)
        self._menu_pending = False
        for widget in (self, self.controls, self.play, self.back, self.forward,
                       self.return_button, self.close_button, self.progress):
            widget.installEventFilter(self)
            widget.setMouseTracking(True)
        owner.video.setMouseTracking(True)
        owner.video.installEventFilter(self)
        self.setMouseTracking(True)

    def reveal_controls(self):
        self._place_controls()
        for widget in (self.controls, self.close_button, self.progress):
            widget.show()
            widget.raise_()
        self._hide_timer.start(3000)

    def hide_controls(self):
        if (self.controls.underMouse() or self.close_button.underMouse()
                or self.progress.underMouse() or self.progress.isSliderDown()):
            self._hide_timer.start(3000)
            return
        for widget in (self.controls, self.close_button, self.progress):
            widget.hide()

    def _place_controls(self):
        hint = self.controls.sizeHint()
        self.controls.setGeometry(max(0, (self.width() - hint.width()) // 2),
                                  max(0, self.height() - hint.height() - 8), hint.width(), hint.height())
        self.progress.setGeometry(16, max(0, self.controls.y() - 24), max(1, self.width() - 32), 20)
        self.close_button.move(self.width() - 36, 8)

    def resizeEvent(self, event):
        super().resizeEvent(event)
        if hasattr(self, "controls"):
            self._place_controls()

    def enterEvent(self, event):
        self.reveal_controls()
        super().enterEvent(event)

    def leaveEvent(self, event):
        self._menu_pending = False
        self._hide_timer.start(3000)
        super().leaveEvent(event)

    def hideEvent(self, event):
        self._menu_pending = False
        self._drag_start = None
        self._hide_timer.stop()
        super().hideEvent(event)

    def _edges_at(self, point):
        edges = Qt.Edge(0)
        if point.x() < 6:
            edges |= Qt.Edge.LeftEdge
        elif point.x() >= self.width() - 6:
            edges |= Qt.Edge.RightEdge
        if point.y() < 6:
            edges |= Qt.Edge.TopEdge
        elif point.y() >= self.height() - 6:
            edges |= Qt.Edge.BottomEdge
        return edges

    def _request_menu(self):
        self._menu_pending = True
        self.raise_()
        self.activateWindow()
        self._open_menu_if_active()

    def _open_menu_if_active(self):
        if self._menu_pending and self.isActiveWindow():
            self._menu_pending = False
            show_window_menu()

    def changeEvent(self, event):
        super().changeEvent(event)
        if event.type() == QEvent.Type.ActivationChange:
            self._open_menu_if_active()

    def _resize_fallback(self, point):
        delta = point - self._drag_start
        rect = QRect(self._drag_rect)
        if self._resize_edges & Qt.Edge.LeftEdge:
            rect.setLeft(min(rect.right() - self.minimumWidth() + 1, rect.left() + delta.x()))
        if self._resize_edges & Qt.Edge.RightEdge:
            rect.setRight(max(rect.left() + self.minimumWidth() - 1, rect.right() + delta.x()))
        if self._resize_edges & Qt.Edge.TopEdge:
            rect.setTop(min(rect.bottom() - self.minimumHeight() + 1, rect.top() + delta.y()))
        if self._resize_edges & Qt.Edge.BottomEdge:
            rect.setBottom(max(rect.top() + self.minimumHeight() - 1, rect.bottom() + delta.y()))
        self.setGeometry(rect)

    def eventFilter(self, watched, event):
        if not isinstance(watched, QWidget) or watched.window() is not self:
            return super().eventFilter(watched, event)
        kind = event.type()
        if kind == QEvent.Type.MouseButtonPress and event.button() == Qt.MouseButton.RightButton:
            self._request_menu()
            return True
        if kind == QEvent.Type.ContextMenu:
            return True
        if kind == QEvent.Type.MouseMove:
            self.reveal_controls()
            point = event.globalPosition().toPoint()
            if self._drag_start is not None and event.buttons() & Qt.MouseButton.LeftButton:
                if self._resize_edges:
                    self._resize_fallback(point)
                else:
                    self.move(self._drag_rect.topLeft() + point - self._drag_start)
                return True
            edges = self._edges_at(self.mapFromGlobal(point))
            cursors = {
                Qt.Edge.LeftEdge: Qt.CursorShape.SizeHorCursor,
                Qt.Edge.RightEdge: Qt.CursorShape.SizeHorCursor,
                Qt.Edge.TopEdge: Qt.CursorShape.SizeVerCursor,
                Qt.Edge.BottomEdge: Qt.CursorShape.SizeVerCursor,
                Qt.Edge.TopEdge | Qt.Edge.LeftEdge: Qt.CursorShape.SizeFDiagCursor,
                Qt.Edge.BottomEdge | Qt.Edge.RightEdge: Qt.CursorShape.SizeFDiagCursor,
                Qt.Edge.TopEdge | Qt.Edge.RightEdge: Qt.CursorShape.SizeBDiagCursor,
                Qt.Edge.BottomEdge | Qt.Edge.LeftEdge: Qt.CursorShape.SizeBDiagCursor,
            }
            if edges:
                watched.setCursor(cursors[edges])
            elif watched is self.owner.video:
                watched.unsetCursor()
        elif kind == QEvent.Type.MouseButtonPress and event.button() == Qt.MouseButton.LeftButton:
            point = event.globalPosition().toPoint()
            edges = self._edges_at(self.mapFromGlobal(point))
            if edges or watched is self.owner.video:
                self._drag_start = None
                self.owner.video.setFocus(Qt.FocusReason.MouseFocusReason)
                handle = self.windowHandle()
                started = handle.startSystemResize(edges) if edges else handle.startSystemMove()
                if not started:
                    self._drag_start = point
                    self._drag_rect = self.geometry()
                    self._resize_edges = edges
                return True
        elif kind == QEvent.Type.MouseButtonRelease and event.button() == Qt.MouseButton.LeftButton:
            self._drag_start = None
        return super().eventFilter(watched, event)

    def closeEvent(self, event):
        event.ignore()
        self.owner._leave_pip()


class MainWindow(QMainWindow):
    release_ready = Signal()
    youtubeTitleReady = Signal(str, str)

    def __init__(self, app):
        super().__init__()
        self.app = app
        self.ctl = None
        self._bridge_pos = 0
        self._osd = []
        self._connected = False
        self._connecting = False
        self._failed = False
        self._chat_open = False
        self._duration = 0
        self._last_move = time.monotonic()
        self._last_cursor = QPoint(-1, -1)
        self._panel_open = False
        self._bar_open = True
        self._pip = False
        self._pip_pending = False
        self._pip_restore_state = Qt.WindowState.WindowNoState
        self._users = []
        self._chat_lines = []
        self._arm_play = None
        self._ready_until = {}
        self._pos_at = 0.0
        self._pos_when = time.monotonic()
        self._speed = 1.0
        self._paused = True
        self._last_elapsed = None
        self._last_duration_str = None
        self._playlist = []
        self._current_path = ""
        self._listed_path = ""
        self._repeat = 0
        self._alone_pending = False
        self._alone_until = 0.0
        self._alone_users_received = False
        self._eof_seen = False
        self._volume_until = 0
        self._hold_pause = None
        self._volume_open = False
        self._tracks_open = False
        self._quality_open = False
        self._stream = ("", "", 0)
        self._title_requests = {}
        self._proxy_state = "off"
        self._proxy_text = ""
        proxy_mgr = getattr(app, "proxy", None)
        if proxy_mgr is not None:
            self._proxy_state, self._proxy_text, _ = proxy_mgr.status()
        self.youtubeTitleReady.connect(self._rename_youtube)
        self._room_names = set()
        self._room_was_ready = False
        self._volume_flash = False
        self._ready_people = []
        self._ready_born = None
        self._ready_leave = None
        self._tracks_lock = None
        self._muted = False
        self._chat_held = False
        self._known_names = None
        self._dev = dev_settings(app.store.data["appearance"].get("dev"))
        self._panel_pos = None
        self._bar_h = int(self._dev.get("bar", BAR_HEIGHT))
        self._awake = SleepInhibit()
        icon = Path(__file__).resolve().parent / "icon.png"
        self._notes = Notifier(str(icon) if icon.is_file() else "")
        self.setWindowTitle(APP_NAME)
        self.resize(1280, 720)
        self.setMinimumSize(860, 520)
        self._build()
        self._apply_youtube_quality()
        self._fill_from_store()
        self.apply_theme()
        self.set_panel(not app.store.has_connection())
        self._ui_timer = QTimer(self)
        self._ui_timer.setInterval(200)
        self._ui_timer.timeout.connect(self._tick)
        self._ui_timer.start()
        self._knob_timer = QTimer(self)
        self._knob_timer.setInterval(33)
        self._knob_timer.timeout.connect(self._knob_tick)
        self._knob_timer.start()
        self._release = {"done": False, "version": None, "error": False}
        self._release_running = False
        self._begin_release_check()

    def _begin_release_check(self):
        if UPDATE_CHANNEL == "draft" or not self.app.store.data["appearance"].get("checkUpdates", True):
            return
        if self._release_running or self._release.get("done"):
            return
        self._release_running = True
        threading.Thread(target=self._release_worker, daemon=True).start()

    def _release_worker(self):
        proxy_mgr = getattr(self.app, "proxy", None)
        proxy_url = _proxy_url(proxy_mgr)
        try:
            found = fetch_newer_stable(__version__, proxy_url=proxy_url)
            self._release = {"done": True, "version": found, "error": False}
        except Exception:
            self._release = {"done": True, "version": None, "error": True}
        self._release_running = False
        try:
            self.release_ready.emit()
        except RuntimeError:
            pass

    def _build(self):
        root = QWidget()
        root.setObjectName("root")
        self.setCentralWidget(root)
        row = QHBoxLayout(root)
        row.setContentsMargins(0, 0, 0, 0)
        row.setSpacing(0)

        column = QWidget()
        column.setObjectName("stage")
        self.stage = column
        self.board = NoticeBoard(column)
        col = QVBoxLayout(column)
        col.setContentsMargins(0, 0, 0, 0)
        col.setSpacing(0)
        stream_proxy = getattr(self.app, "stream_proxy", None)
        proxy_port = getattr(stream_proxy, "port", 0) if stream_proxy is not None else 0
        resolver = getattr(self.app, "resolver", None)
        try:
            self.video = Picture(self.app.runtime, proxy_port=proxy_port, resolver=resolver)
        except TypeError:
            try:
                self.video = Picture(self.app.runtime, proxy_port=proxy_port)
            except TypeError:
                self.video = Picture(self.app.runtime)
        if resolver is not None and hasattr(self.video, "set_resolver"):
            self.video.set_resolver(resolver)
        self.video.fullscreenRequested.connect(self._toggle_full)
        self.video.volumeChanged.connect(self._show_volume)
        self.video.arrowPressed.connect(self._on_arrow)
        self.video.filesDropped.connect(self._open_drop, Qt.ConnectionType.QueuedConnection)
        self.video.enterPressed.connect(self._enter_chat)
        self.video.youtubeAuthRequired.connect(self._youtube_auth_required)
        self.video.youtubeLoadFailed.connect(self._youtube_load_failed)
        self.board.repaint_frame = self.video.redraw
        self.video.notes = self.board.paint_on
        col.addWidget(self.video, 1)
        self._pip_window = PipWindow(self)
        self.destroyed.connect(self._pip_window.deleteLater)
        self.pip_controls = self._pip_window.controls
        self.pip_play = self._pip_window.play
        self.pip_return = self._pip_window.return_button
        self._pip_placeholder = QWidget()
        placeholder = QVBoxLayout(self._pip_placeholder)
        placeholder.addStretch()
        note = QLabel()
        self._mark(note, 160)
        note.setAlignment(Qt.AlignmentFlag.AlignCenter)
        note.setWordWrap(True)
        placeholder.addWidget(note)
        restore = QPushButton()
        self._mark(restore, 158)
        restore.clicked.connect(self._leave_pip)
        placeholder.addWidget(restore, 0, Qt.AlignmentFlag.AlignHCenter)
        placeholder.addStretch()
        col.addWidget(self._pip_placeholder, 1)
        self._pip_placeholder.hide()

        self.bar = QWidget(column)
        self.bar.setObjectName("bar")
        self._overlay(self.bar)
        bar = QHBoxLayout(self.bar)
        bar.setContentsMargins(10, 8, 10, 8)
        self.play = IconButton("play")
        self.elapsed = QLabel("0:00")
        self.slider = SeekBar(Qt.Orientation.Horizontal)
        self.slider.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.slider.setRange(0, SEEK_STEPS)
        self.total = QLabel("0:00")
        self.volume_btn = IconButton("speaker")
        self.volume_btn.setCheckable(True)
        self.tracks_btn = IconButton("tracks")
        self.tracks_btn.setCheckable(True)
        self.tracks_btn.setEnabled(False)
        self.quality_btn = IconButton("quality")
        self.quality_btn.setCheckable(True)
        self.quality_btn.hide()
        self.ready = IconButton("ready")
        self.ready.setCheckable(True)
        self.chat_btn = IconButton("chat")
        self.chat_btn.setCheckable(True)
        self.room = IconButton("room")
        self.room.setCheckable(True)
        self.play.clicked.connect(self._toggle_pause)
        self.slider.sliderReleased.connect(self._seek_released)
        self.volume_btn.clicked.connect(self._toggle_volume_popup)
        self.tracks_btn.clicked.connect(self._toggle_tracks_popup)
        self.quality_btn.clicked.connect(self._toggle_quality_popup)
        self.ready.clicked.connect(self._toggle_ready)
        self.chat_btn.clicked.connect(self._toggle_chat_field)
        self.room.clicked.connect(self._toggle_room)
        for widget in (self.play, self.ready, self.elapsed, self.slider, self.total, self.volume_btn,
                       self.tracks_btn, self.quality_btn, self.chat_btn, self.room):
            bar.addWidget(widget)
        for button in (self.play, self.ready, self.chat_btn, self.room, self.volume_btn,
                       self.tracks_btn, self.quality_btn):
            button.setObjectName("baricon")
        bar.setStretchFactor(self.slider, 1)

        self.chat_line = QWidget(column)
        self.chat_line.setObjectName("chatline")
        self._overlay(self.chat_line)
        self.chat_line.hide()
        chat_row = QHBoxLayout(self.chat_line)
        chat_row.setContentsMargins(10, 0, 2, 0)
        chat_row.setSpacing(0)
        self.bar_message = QLineEdit()
        self._mark(self.bar_message, 4, "placeholder")
        self.bar_message.returnPressed.connect(self._send_bar_chat)
        self.bar_message.textChanged.connect(self._arm_chat_timer)
        self.bar_send = IconButton("send")
        self.bar_send.setFixedSize(32, 32)
        self.bar_send.setObjectName("baricon")
        self.bar_send.clicked.connect(self._send_bar_chat)
        chat_row.addWidget(self.bar_message, 1)
        chat_row.addWidget(self.bar_send, 0, Qt.AlignmentFlag.AlignRight | Qt.AlignmentFlag.AlignVCenter)

        self.volume_box = QWidget(column)
        self.volume_box.setObjectName("volume")
        self._overlay(self.volume_box)
        self.volume_box.hide()
        volume_row = QHBoxLayout(self.volume_box)
        volume_row.setContentsMargins(12, 6, 12, 6)
        volume_row.setSpacing(12)
        self.mute_h = IconButton("mute")
        self.mute_h.setObjectName("muteicon")
        self.mute_h.setFixedSize(22, 22)
        self.mute_h.setCheckable(True)
        self.mute_h.clicked.connect(self._toggle_mute)
        self.volume = QSlider(Qt.Orientation.Horizontal)
        self.volume.setObjectName("volumebar")
        self.volume.setRange(0, VOLUME_MAX)
        self.volume.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.volume.valueChanged.connect(self._on_horizontal_volume)
        self.volume_text = QLabel("0")
        self.volume_text.setAlignment(Qt.AlignmentFlag.AlignRight | Qt.AlignmentFlag.AlignVCenter)
        volume_row.addWidget(self.mute_h)
        volume_row.addWidget(self.volume, 1)
        volume_row.addWidget(self.volume_text)
        self._lock_volume_digits()
        self._refresh_speaker()

        self.volume_pop = QWidget(column)
        self.volume_pop.setObjectName("volumepop")
        self._overlay(self.volume_pop)
        self.volume_pop.hide()
        self.volume_pop.setFixedWidth(56)
        volume_pop_col = QVBoxLayout(self.volume_pop)
        volume_pop_col.setContentsMargins(10, 8, 10, 10)
        volume_pop_col.setSpacing(6)
        self.volume_readout = QLabel("0")
        self.volume_readout.setAlignment(Qt.AlignmentFlag.AlignHCenter | Qt.AlignmentFlag.AlignVCenter)
        self.volume_readout.setFixedWidth(36)
        self.volume_slider = QSlider(Qt.Orientation.Vertical)
        self.volume_slider.setObjectName("volumebar")
        self.volume_slider.setRange(0, VOLUME_MAX)
        self.volume_slider.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.volume_slider.setFixedHeight(120)
        self.volume_slider.valueChanged.connect(self._on_vertical_volume)
        volume_pop_col.addWidget(self.volume_readout, 0, Qt.AlignmentFlag.AlignHCenter)
        volume_pop_col.addWidget(self.volume_slider, 1, Qt.AlignmentFlag.AlignHCenter)
        self.mute_v = IconButton("mute")
        self.mute_v.setParent(self.volume_pop)
        self.mute_v.setObjectName("muteicon")
        self.mute_v.setFixedSize(22, 22)
        self.mute_v.setCheckable(True)
        self.mute_v.clicked.connect(self._toggle_mute)

        self.tracks_pop = self._track_popup()
        self.quality_pop = self._track_popup()

        row.addWidget(column, 1)

        self.panel = QWidget(column)
        self.panel.setObjectName("panel")
        self._overlay(self.panel)
        side = QVBoxLayout(self.panel)
        side.setSizeConstraint(QLayout.SizeConstraint.SetNoConstraint)
        side.setContentsMargins(16, 16, 16, 16)
        side.setSpacing(8)

        banner_row = QHBoxLayout()
        self._banner_row = banner_row
        banner_row.setSpacing(8)
        self.banner = ClickBox()
        self.banner.setObjectName("banner")
        self.banner.setAttribute(Qt.WidgetAttribute.WA_StyledBackground, True)
        self.banner.setAutoFillBackground(True)
        self.banner.setFixedHeight(44)
        self.banner.setCursor(Qt.CursorShape.PointingHandCursor)
        self.banner.setAttribute(Qt.WidgetAttribute.WA_NoMousePropagation, True)
        self.banner.clicked.connect(lambda: self._open_settings(0))
        inside = QHBoxLayout(self.banner)
        inside.setContentsMargins(14, 0, 14, 0)
        self.banner_text = QLabel(tr(5))
        self.banner_dot = QLabel("●")
        self.banner_text.setAttribute(Qt.WidgetAttribute.WA_TransparentForMouseEvents, True)
        self.banner_dot.setAttribute(Qt.WidgetAttribute.WA_TransparentForMouseEvents, True)
        inside.addWidget(self.banner_text)
        inside.addStretch(1)
        inside.addWidget(self.banner_dot)
        self.proxy_banner = ClickBox()
        self.proxy_banner.setObjectName("banner")
        self.proxy_banner.setAttribute(Qt.WidgetAttribute.WA_StyledBackground, True)
        self.proxy_banner.setAutoFillBackground(True)
        self.proxy_banner.setFixedHeight(44)
        self.proxy_banner.setCursor(Qt.CursorShape.PointingHandCursor)
        self.proxy_banner.setAttribute(Qt.WidgetAttribute.WA_NoMousePropagation, True)
        self.proxy_banner.clicked.connect(self._open_proxy)
        proxy_inside = QHBoxLayout(self.proxy_banner)
        proxy_inside.setContentsMargins(12, 0, 12, 0)
        proxy_inside.setSpacing(6)
        self.proxy_banner_text = QLabel(tr(179))
        self.proxy_banner_dot = QLabel("●")
        self.proxy_banner_text.setAttribute(Qt.WidgetAttribute.WA_TransparentForMouseEvents, True)
        self.proxy_banner_dot.setAttribute(Qt.WidgetAttribute.WA_TransparentForMouseEvents, True)
        proxy_inside.addWidget(self.proxy_banner_text)
        proxy_inside.addWidget(self.proxy_banner_dot)
        self.proxy_banner.hide()
        self.gear = IconButton("gear")
        self.gear.setObjectName("panelicon")
        self.gear.clicked.connect(lambda: self._open_settings(1))
        self.panel_home = IconButton("arrow_right")
        self.panel_home.setObjectName("panelicon")
        self.panel_home.setToolTip(tr(114))
        self.panel_home.setAccessibleName(tr(114))
        self.panel_home.clicked.connect(self._reset_panel_position)
        self.panel_home.hide()
        banner_row.addWidget(self.banner, 1)
        banner_row.addWidget(self.proxy_banner)
        banner_row.addWidget(self.gear)
        banner_row.addWidget(self.panel_home)
        side.addLayout(banner_row)

        self.reconnect = QPushButton()
        self._mark(self.reconnect, 10)
        self.reconnect.clicked.connect(self._reconnect)
        self.reconnect.hide()
        side.addWidget(self.reconnect)

        users_title = QLabel()
        users_title.setObjectName("heading")
        self._mark(users_title, 1)
        self.users_title = users_title
        side.addWidget(users_title)
        self.room_users = UserTable()
        side.addWidget(self.room_users)

        playlist_title = QLabel()
        playlist_title.setObjectName("heading")
        self._mark(playlist_title, 2)
        self.playlist_title = playlist_title
        playlist_row = QHBoxLayout()
        playlist_row.setSpacing(0)
        playlist_row.addWidget(playlist_title)
        self.files_add = IconButton("add")
        self.link_add = IconButton("link")
        self.share_link = IconButton("share")
        for button in (self.files_add, self.link_add):
            button.setObjectName("panelicon")
            button.setProperty("compact", True)
            button.setFixedSize(24, 24)
            playlist_row.addWidget(button)
        playlist_row.addStretch(1)
        self.share_link.setObjectName("panelicon")
        self.share_link.setProperty("compact", True)
        self.share_link.setFixedSize(24, 24)
        self.share_link.setEnabled(False)
        playlist_row.addWidget(self.share_link)
        self.files_add.clicked.connect(self._pick_files)
        self.link_add.clicked.connect(self._pick_link)
        self.share_link.clicked.connect(self._share_current_youtube)
        side.addLayout(playlist_row)
        self._translate_media_buttons()
        self._youtube_network = QNetworkAccessManager(self)
        self.files = FileList()
        self.files.setObjectName("playlist")
        self.files.setVerticalScrollBarPolicy(Qt.ScrollBarPolicy.ScrollBarAlwaysOff)
        self.files.setHorizontalScrollBarPolicy(Qt.ScrollBarPolicy.ScrollBarAlwaysOff)
        self.files.removed.connect(self._remove_file)
        self.files.chosen.connect(lambda path: self._play_path(path, start=True))
        self.files.moved.connect(self._reorder_file)
        side.addWidget(self.files)

        self.status = QLabel("")
        self.status.setWordWrap(True)
        self.status.hide()
        side.addWidget(self.status)

        chat_title = QLabel()
        chat_title.setObjectName("heading")
        self._mark(chat_title, 3)
        self.chat_title = chat_title
        side.addWidget(chat_title)
        self.chat = QTextEdit()
        self.chat.setObjectName("roomchat")
        self.chat.setReadOnly(True)
        self.chat.setVerticalScrollBarPolicy(Qt.ScrollBarPolicy.ScrollBarAlwaysOff)
        side.addWidget(self.chat, 1)
        self.user_scroll = EdgeScroll(Qt.Orientation.Horizontal, self.panel)
        self.file_scroll = EdgeScroll(Qt.Orientation.Vertical, self.panel)
        self.chat_scroll = EdgeScroll(Qt.Orientation.Vertical, self.panel)
        self.user_scroll.attach(self.room_users.files_scroll.horizontalScrollBar())
        self.file_scroll.attach(self.files.verticalScrollBar())
        self.chat_scroll.attach(self.chat.verticalScrollBar())
        self.room_users.wheeled.connect(self.user_scroll.bump)
        self._panel_width = bounded_panel(self._dev.get("panel", self.app.store.data["appearance"].get("panelWidth")))
        self._grip = None
        self._chat_timer = QTimer(self)
        self._chat_timer.setSingleShot(True)
        self._chat_timer.timeout.connect(self._close_chat_if_empty)
        self.panel.setMouseTracking(True)
        qt = QApplication.instance()
        if not hasattr(qt, "_scroll_edges"):
            qt._scroll_edges = ScrollEdges(qt)
        QApplication.instance().installEventFilter(self)
        hints = QGuiApplication.styleHints()
        changed = getattr(hints, "colorSchemeChanged", None)
        if changed is not None:
            changed.connect(self._on_system_theme)
        self._chat_keys = []
        for key in (Qt.Key.Key_Return, Qt.Key.Key_Enter):
            shortcut = QShortcut(QKeySequence(key), self)
            shortcut.setContext(Qt.ShortcutContext.WindowShortcut)
            shortcut.activated.connect(self._enter_chat)
            self._chat_keys.append(shortcut)
        self._place_overlays()

    def _overlay(self, widget):
        widget.setAttribute(Qt.WidgetAttribute.WA_StyledBackground, True)
        widget.setAttribute(Qt.WidgetAttribute.WA_AlwaysStackOnTop, True)
        widget.setAutoFillBackground(True)
        widget.setAttribute(Qt.WidgetAttribute.WA_NoMousePropagation, True)

    def _track_popup(self):
        popup = QScrollArea(self.stage)
        popup.setObjectName("trackpop")
        popup.setFrameShape(QFrame.Shape.NoFrame)
        popup.setWidgetResizable(True)
        popup.setHorizontalScrollBarPolicy(Qt.ScrollBarPolicy.ScrollBarAlwaysOff)
        popup.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        body = QWidget()
        layout = QVBoxLayout(body)
        layout.setContentsMargins(10, 8, 10, 8)
        layout.setSpacing(2)
        popup.setWidget(body)
        popup.viewport().setAutoFillBackground(False)
        body.setAutoFillBackground(False)
        self._overlay(popup)
        popup.hide()
        return popup

    def eventFilter(self, watched, event):
        if not isinstance(watched, QWidget) or watched.window() not in (self, getattr(self, "_pip_window", None)):
            return super().eventFilter(watched, event)
        kind = event.type()
        if kind == QEvent.Type.KeyPress and self._player_key(event):
            return True
        if watched.window() is self._pip_window:
            return super().eventFilter(watched, event)
        if self._grip is not None and (
                kind == QEvent.Type.UngrabMouse and watched is self.panel or
                kind == QEvent.Type.Hide and watched is self.panel or
                kind == QEvent.Type.WindowDeactivate and watched is self):
            self._release_grip(False)
        if kind == QEvent.Type.MouseButtonPress:
            self._close_popups(watched)
        if kind == QEvent.Type.MouseButtonPress and self._press_edge(event):
            return True
        if kind == QEvent.Type.MouseButtonPress and self._press_grip(watched, event):
            return True
        if kind == QEvent.Type.MouseButtonPress:
            self._dismiss_panel(watched, event)
        if self._grip is not None and kind == QEvent.Type.MouseMove:
            self._drag_grip(event)
            return True
        if self._grip is not None and kind == QEvent.Type.MouseButtonRelease and event.button() == Qt.MouseButton.LeftButton:
            self._release_grip()
            return True
        if kind == QEvent.Type.MouseMove and watched is self.panel:
            self._grip_cursor(event)
        if watched is self.stage and kind == QEvent.Type.Resize:
            self._place_overlays()
        elif kind == QEvent.Type.Wheel:
            if hasattr(self, "files") and watched is self.files.viewport():
                self.file_scroll.bump()
            elif hasattr(self, "chat") and watched is self.chat.viewport():
                self.chat_scroll.bump()
        return super().eventFilter(watched, event)

    def showEvent(self, event):
        super().showEvent(event)
        self._place_overlays()

    def _place_overlays(self):
        if not hasattr(self, "panel"):
            return
        width = self.stage.width()
        height = self.stage.height()
        inset = self._bar_height()
        gap = FLOAT_GAP if self._is_modern() else 0
        bar_rect = self._bar_rect()
        if self._bar_open:
            self.bar.setGeometry(bar_rect)
            self.bar.layout().activate()
        if self._panel_open:
            self.panel.setGeometry(self._panel_rect())
            self.panel.show()
        else:
            self.panel.hide()
        self._fit_playlist()
        box_w = max(1, int(round(width * 0.2)))
        box_h = 44
        if self._chat_open:
            self.chat_line.setGeometry(
                max(0, (width - box_w) // 2),
                max(0, height - inset - gap - 16 - box_h),
                box_w,
                box_h,
            )
            self.chat_line.show()
        else:
            self.chat_line.hide()
        self._place_edge_scrolls()
        box_width, box_height = 280, 40
        self.volume_box.setGeometry(
            max(0, (width - box_width) // 2),
            max(0, height - inset - gap - 90),
            min(box_width, width),
            box_height,
        )
        self._place_pops()
        self._stack_chrome()

    def _stack_chrome(self):
        if not hasattr(self, "bar"):
            return
        self.bar.raise_()
        self.panel.raise_()
        if self._chat_open:
            self.chat_line.raise_()
        self.volume_box.raise_()
        if self._volume_open or self._volume_flash:
            self.volume_pop.raise_()
        if self._tracks_open:
            self.tracks_pop.raise_()
        if self._quality_open:
            self.quality_pop.raise_()

    def _place_pops(self):
        if not hasattr(self, "volume_pop"):
            return
        show_volume = self._volume_open or self._volume_flash
        self.volume_pop.setVisible(show_volume)
        self.tracks_pop.setVisible(self._tracks_open)
        self.quality_pop.setVisible(self._quality_open)
        if show_volume:
            self._fit_volume_pop()
            hint = self.volume_pop.sizeHint()
            self._move_pop(self.volume_pop, self.volume_btn, self.volume_pop.width(), max(hint.height(), 1))
            self._place_volume_mute()
        if self._tracks_open:
            hint = self.tracks_pop.widget().sizeHint()
            width = max(160, min(280, hint.width()))
            height = max(48, hint.height())
            if self._tracks_lock is None:
                self._tracks_lock = (width, height)
            else:
                width = max(width, self._tracks_lock[0])
                height = max(height, self._tracks_lock[1])
            self._move_track_pop(self.tracks_pop, self.tracks_btn, width, height)
        if self._quality_open:
            self._move_track_pop(self.quality_pop, self.quality_btn, 160, self.quality_pop.widget().sizeHint().height())

    def _move_track_pop(self, popup, button, width, height):
        available = max(1, self._bar_rect().top() - POP_GAP - 8)
        self._move_pop(popup, button, width, min(available, height))

    def _fit_volume_pop(self):
        top = 8
        gap = 6
        number_h = self.volume_readout.sizeHint().height()
        above = top + number_h + gap
        layout = self.volume_pop.layout()
        layout.setContentsMargins(10, top, 10, above)
        layout.setSpacing(gap)
        self.volume_pop.setFixedWidth(max(56, self.volume_readout.width() + 20))
        layout.activate()

    def _place_volume_mute(self):
        band = self.volume_pop.layout().contentsMargins().bottom()
        side = self.mute_v.width()
        x = max(0, (self.volume_pop.width() - side) // 2)
        y = self.volume_pop.height() - band + max(0, (band - side) // 2)
        self.mute_v.setGeometry(x, y, side, side)
        self.mute_v.raise_()

    def _move_pop(self, popup, button, width, height):
        origin = button.mapTo(self.stage, QPoint(0, 0))
        x = origin.x() + button.width() // 2 - width // 2
        bar_top = self.bar.mapTo(self.stage, QPoint(0, 0)).y()
        y = bar_top - height - POP_GAP
        x = max(8, min(x, max(8, self.stage.width() - width - 8)))
        y = max(8, y)
        if popup.geometry() == QRect(x, y, width, height):
            return
        popup.setGeometry(x, y, width, height)

    def _inside(self, widget, target):
        while widget is not None:
            if widget is target:
                return True
            widget = widget.parentWidget()
        return False

    def _dismiss_panel(self, watched, event):
        if not self._panel_open:
            return
        if event.button() != Qt.MouseButton.LeftButton:
            return
        widget = watched if isinstance(watched, QWidget) else None
        if widget is None or widget.window() is not self:
            return
        if self._popup_widget(widget):
            return
        if self._inside(widget, self.panel) or self._inside(widget, self.bar):
            return
        point = event.globalPosition().toPoint()
        if any(target.isVisible() and target.rect().contains(target.mapFromGlobal(point))
               for target in (self.panel, self.bar, self.volume_pop, self.tracks_pop, self.quality_pop, self.chat_line)):
            return
        self.set_panel(False)

    def _popup_widget(self, widget):
        if isinstance(widget, EdgeScroll) and widget._native is not None:
            widget = widget._native
        while widget is not None:
            if widget in (self.volume_pop, self.tracks_pop, self.quality_pop,
                          self.volume_btn, self.tracks_btn, self.quality_btn):
                return True
            widget = widget.parentWidget()
        return False

    def _close_popups(self, watched):
        if not (self._volume_open or self._tracks_open or self._quality_open):
            return False
        if self._popup_widget(watched):
            return False
        self._volume_open = False
        self._tracks_open = False
        self._quality_open = False
        self.volume_btn.setChecked(False)
        self.tracks_btn.setChecked(False)
        self.quality_btn.setChecked(False)
        self._tracks_lock = None
        self.volume_pop.hide()
        self.tracks_pop.hide()
        self.quality_pop.hide()
        return False

    def _toggle_volume_popup(self):
        show = not self._volume_open
        self._close_popups(None)
        self._volume_open = show
        self.volume_btn.setChecked(self._volume_open)
        if self._volume_open:
            self._sync_volume_slider(self.volume.value())
            self._set_bar(True)
        self._place_overlays()

    def _on_vertical_volume(self, value):
        level = int(value)
        self._set("volume", level)
        ceiling = self.volume_slider.maximum()
        if self.volume.maximum() != ceiling:
            self.volume.setRange(0, ceiling)
        self.volume.blockSignals(True)
        self.volume.setValue(level)
        self.volume.blockSignals(False)
        self.volume_text.setText(str(level))
        self.volume_readout.setText(str(level))

    def _on_horizontal_volume(self, value):
        level = int(value)
        self._set("volume", level)
        self.volume_text.setText(str(level))
        self._sync_volume_slider(level)

    def _sync_volume_slider(self, level):
        if not hasattr(self, "volume_slider"):
            return
        ceiling = self.volume.maximum()
        self.volume_slider.blockSignals(True)
        if self.volume_slider.maximum() != ceiling:
            self.volume_slider.setRange(0, ceiling)
        self.volume_slider.setValue(int(level))
        self.volume_slider.blockSignals(False)
        self.volume_readout.setText(str(int(level)))
        self._refresh_speaker()

    def _refresh_speaker(self):
        if not hasattr(self, "volume_btn"):
            return
        level = self.volume.value() if hasattr(self, "volume") else 0
        self.volume_btn.set_silent(self._muted or int(level) <= 0)

    def _toggle_tracks_popup(self):
        show = not self._tracks_open and bool(self._playlist or self._stream[0])
        self._close_popups(None)
        self._tracks_open = show
        self.tracks_btn.setChecked(self._tracks_open)
        if self._tracks_open:
            self._fill_tracks()
            self._set_bar(True)
        self._place_overlays()

    def _toggle_quality_popup(self):
        show = not self._quality_open and bool(self._stream[0])
        self._close_popups(None)
        self._quality_open = show
        self.quality_btn.setChecked(show)
        if show:
            self._fill_quality()
            self._set_bar(True)
        self._place_overlays()

    def _track_name(self, track):
        title = str(track.get("title") or "").strip()
        lang = str(track.get("lang") or "").strip()
        if title and lang and lang.lower() not in title.lower():
            return "{} ({})".format(title, lang)
        if title:
            return title
        if lang:
            return lang
        return trf(14, track.get("id"))

    def _clear_track_rows(self, popup):
        layout = popup.widget().layout()
        while layout.count():
            item = layout.takeAt(0)
            widget = item.widget()
            if widget is not None:
                widget.hide()
                widget.setParent(None)
                widget.deleteLater()
        return layout

    def _read_tracks(self):
        raw = self._get("track-list") or []
        return [track for track in raw if isinstance(track, dict)] if isinstance(raw, list) else []

    def _fill_tracks(self):
        layout = self._clear_track_rows(self.tracks_pop)
        raw = self._read_tracks()
        all_subs = [track for track in raw if track.get("type") == "sub"]
        audios = [track for track in raw if track.get("type") == "audio"]
        subs = subtitle_tracks(raw) if self._stream[0] else all_subs
        if all_subs:
            self._track_heading(layout, tr(12))
            self._track_row(layout, {"id": "no", "selected": not any(t.get("selected") for t in all_subs)},
                            "sid", tr(122))
            for track in subs:
                self._track_row(layout, track, "sid")
        self._track_heading(layout, tr(13))
        if self._stream[0]:
            selected = next((track for track in audios if track.get("selected")), {})
            for name, track in audio_tracks(raw):
                self._track_row(layout, {**track, "selected": bool(selected) and
                                        track_language(track) == track_language(selected)}, "aid", name)
        else:
            for track in audios:
                self._track_row(layout, track, "aid")
        layout.activate()

    def _fill_quality(self):
        layout = self._clear_track_rows(self.quality_pop)
        self._track_heading(layout, tr(120))
        tracks = quality_tracks(self._read_tracks())
        for height, track in tracks:
            self._track_row(layout, track, "vid", quality_label(height))
        if not tracks:
            self._track_heading(layout, tr(121))
        layout.activate()

    def _track_heading(self, layout, text):
        label = QLabel(text)
        label.setObjectName("heading")
        layout.addWidget(label)

    def _track_row(self, layout, track, kind, name=None):
        name = name or self._track_name(track)
        button = QPushButton(name)
        button.setToolTip(name)
        button.setObjectName("trackrow")
        button.setCheckable(True)
        button.setChecked(bool(track.get("selected")))
        button.setMinimumHeight(28)
        button.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        button.setCursor(Qt.CursorShape.PointingHandCursor)
        ident = track.get("id")
        button.clicked.connect(lambda _checked=False, name=kind, track_id=ident: self._pick_track(name, track_id))
        layout.addWidget(button)

    def _pick_track(self, kind, track_id):
        if track_id is None:
            return
        self._set("file-local-options/vid" if kind == "vid" else kind, track_id)
        if kind == "vid":
            self._close_popups(None)
        else:
            self._fill_tracks()
        self._place_overlays()

    def _is_modern(self):
        return self.app.store.data["appearance"].get("style") == "modern"

    def _bar_height(self):
        return getattr(self, "_bar_h", BAR_HEIGHT)

    def apply_dev(self, spec):
        self._dev = dev_settings(spec)
        values = _dev_values(self.app.store.data["appearance"], self._dev)
        self._bar_h = values["bar"]
        self._panel_width = values["panel"]
        self.apply_theme()
        self._sync_chapters()

    def _fill_from_store(self):
        self._refresh_banner()

    def apply_theme(self, light=False):
        appearance = self.app.store.data["appearance"]
        theme = _shown_theme(appearance.get("theme"))
        state = (theme, {key: appearance.get(key) for key in (
            "accentColor", "accentColor2", "uiFontSize", "chatFontSize",
            "subFont", "subFontSize", "subColor", "style", "panelWidth", "mainPanel")}, deepcopy(self._dev))
        if state == getattr(self, "_theme_state", None):
            return
        self._theme_state = state
        self._banner_row.setDirection(QHBoxLayout.Direction.RightToLeft if self._panel_left() else
                                      QHBoxLayout.Direction.LeftToRight)
        self.panel_home.set_kind("arrow_left" if self._panel_left() else "arrow_right")
        if not self._dev.get("panel_drag", True):
            self._panel_pos = None
        for widget in (self.banner, self.proxy_banner, self.users_title, self.playlist_title, self.chat_title):
            widget.setMouseTracking(True)
            widget.setCursor(Qt.CursorShape.PointingHandCursor if widget in (self.banner, self.proxy_banner)
                             else Qt.CursorShape.ArrowCursor)
        accent = appearance.get("accentColor")
        self.setStyleSheet(_stylesheet(theme, accent, self._face_paint(theme)) + self._chrome_css(theme))
        dev = _dev_values(appearance, self._dev)
        ui = dev.get("ui") or {}
        ui_point = max(1, min(96, int(ui.get("size") or appearance.get("uiFontSize") or 13)))
        font = QFont()
        if ui.get("family"):
            font.setFamily(ui["family"])
        font.setBold(bool(ui.get("bold")))
        font.setPointSize(ui_point)
        if QApplication.instance().font() != font:
            QApplication.instance().setFont(font)
        self.setFont(font)
        alfa_spec = dev.get("alfa") or {}
        alfa = max(1, min(96, int(alfa_spec.get("size") or 10)))
        block = QFont(font)
        if alfa_spec.get("family"):
            block.setFamily(alfa_spec["family"])
        block.setBold(bool(alfa_spec.get("bold")))
        block.setPointSize(alfa)
        self.chat.setFont(block)
        self.chat.document().setDefaultFont(block)
        text_css = "{}pt".format(alfa)
        self.room_users._text_css = text_css
        self.files.setFont(block)
        self.room_users.setFont(block)
        plain = QFont(block)
        plain.setBold(False)
        if hasattr(self, "volume_text"):
            self.volume_text.setFont(plain)
        if hasattr(self, "volume_readout"):
            self.volume_readout.setFont(plain)
        self._lock_volume_digits()
        titles = dev.get("titles") or {}
        beta = max(1, min(96, int(titles.get("size") or ui_point)))
        alfa_family = _css_family(alfa_spec.get("family"))
        beta_family = _css_family(titles.get("family"))
        ui_family = _css_family(ui.get("family"))
        alfa_weight = 700 if alfa_spec.get("bold") else 400
        beta_weight = 700 if titles.get("bold", True) else 400
        ui_weight = 700 if ui.get("bold") else 400
        alfa_ink = _dev_ink(alfa_spec, theme)
        beta_ink = _dev_ink(titles, theme)
        alfa_color = " color: {};".format(alfa_ink) if alfa_ink else ""
        beta_color = " color: {};".format(beta_ink) if beta_ink else ""
        self.setStyleSheet(
            self.styleSheet()
            + """
            QMainWindow, QDialog, QWidget {{
                font-size: {ui_size}pt;
                font-weight: {ui_weight};{ui_family}
            }}
            QTextEdit#roomchat, QListWidget#playlist, QListWidget#playlist::item,
            QWidget#usersbox QLabel {{
                font-size: {size};
                font-weight: {alfa_weight};{alfa_family}{alfa_color}
            }}
            QWidget#volume QLabel, QWidget#volumepop QLabel, QPushButton#trackrow {{
                font-size: {alfa}pt;
                font-weight: 400;{alfa_family}{alfa_color}
            }}
            QWidget#trackpop QLabel#heading {{
                font-size: {beta}pt;
                font-weight: {beta_weight};{beta_family}{beta_color}
            }}
            """.format(
                ui_size=ui_point,
                ui_weight=ui_weight,
                ui_family=ui_family,
                size=text_css,
                alfa=alfa,
                beta=beta,
                alfa_family=alfa_family,
                alfa_weight=alfa_weight,
                alfa_color=alfa_color,
                beta_family=beta_family,
                beta_weight=beta_weight,
                beta_color=beta_color,
            )
        )
        ink = _dev_ink(ui, theme)
        if ink:
            self.setStyleSheet(self.styleSheet() + " QLabel {{ color: {}; }}".format(ink))
        self.setFont(font)
        self._pip_window.setFont(font)
        self._pip_window.setStyleSheet(self.styleSheet() + " QWidget#pipwindow { background: black; }")
        self._apply_subtitles()
        self._refresh_osd()
        pal = _palette(theme, appearance.get("accentColor"))
        for button in (self.play, self.pip_play, self._pip_window.back, self._pip_window.forward,
                       self.pip_return, self.ready, self.chat_btn, self.room, self.gear, self.panel_home, self.bar_send,
                       self.volume_btn, self.tracks_btn, self.quality_btn, self.files_add, self.link_add,
                       self.share_link, self.mute_h, self.mute_v):
            button.set_ink(pal["button_fg"], pal["on_fg"], pal["accent"])
        self._refresh_banner()
        self._refresh_files()
        self._paint_chat()
        self._paint_users()
        self._style_titles()
        self._apply_skin()
        self._apply_bar_buttons()
        self._place_overlays()

    def _face_paint(self, theme):
        face = (self._dev or {}).get("face") or {}
        paint = {}
        for key in ("bg", "field", "border", "button", "button_fg"):
            ink = _dev_ink(face.get(key), theme)
            if ink:
                paint[key] = ink
        return paint

    def _chrome_css(self, theme):
        pal = _palette(theme, self.app.store.data["appearance"].get("accentColor"))
        pal.update(self._face_paint(theme))
        dev = self._dev or {}
        modern = self._is_modern()
        radius = 12 if modern else 0
        bar_alpha = dev.get("bar_alpha", 90)
        panel_alpha = dev.get("panel_alpha", 90)
        bar = _rgba(pal["bg"], bar_alpha)
        panel = _rgba(pal["bg"], panel_alpha)
        return (
            "QWidget#bar {{"
            " background-color: {bar}; border: none; border-radius: {radius}px; }}"
            "QWidget#panel {{"
            " background-color: {panel}; border: none; border-radius: {radius}px; }}"
            "QWidget#chatline, QWidget#volume, QWidget#volumepop, QWidget#trackpop {{"
            " background-color: {bar}; border: none; }}"
            "QWidget#bar QLabel, QWidget#volume QLabel {{ background: transparent; }}"
        ).format(bar=bar, panel=panel, radius=radius)

    def _apply_bar_buttons(self):
        flags = (self._dev or {}).get("bar_buttons") or {}
        modern = self._is_modern()
        mapping = {
            "play": self.play,
            "ready": self.ready,
            "volume": self.volume_btn,
            "tracks": self.tracks_btn,
            "quality": self.quality_btn,
            "chat": self.chat_btn,
            "room": self.room,
        }
        shown = {key: bool(flags.get(key, True)) for key in mapping}
        shown["ready"] &= not modern
        shown["chat"] &= not modern
        shown["tracks"] &= self._tracks_useful()
        shown["quality"] = bool(self._stream[0])
        changed = False
        for key, widget in mapping.items():
            if widget.isHidden() == shown[key]:
                widget.setVisible(shown[key])
                changed = True
        if not shown["volume"]:
            self._volume_open = False
            self.volume_pop.hide()
        if not shown["tracks"]:
            self._tracks_open = False
            self.tracks_btn.setChecked(False)
            self.tracks_pop.hide()
        if not modern and not shown["chat"]:
            self._chat_open = False
            self.chat_line.hide()
        if changed:
            self._place_overlays()

    def _tracks_useful(self):
        subs = 0
        audios = 0
        for track in self._read_tracks():
            kind = track.get("type")
            if kind == "sub":
                subs += 1
            elif kind == "audio":
                audios += 1
        return subs > 0 or audios > 1

    def _bar_cut(self):
        if not self._is_modern():
            return 0
        cut = (self._dev or {}).get("bar_inset", 30)
        try:
            return max(0, min(40, int(cut)))
        except (TypeError, ValueError):
            return 30

    def _apply_skin(self):
        theme = _shown_theme(self.app.store.data["appearance"].get("theme"))
        face = (self._dev or {}).get("face") or {}
        ready = _dev_ink(face.get("ready"), theme) or "#3EAD62"
        away = _dev_ink(face.get("away"), theme) or "#C4453C"
        if hasattr(self, "ready"):
            self.ready._ready_on = QColor(ready)
            self.ready._ready_off = QColor(away)
            self.ready.update()
        if hasattr(self, "board"):
            self.board.ready_on = ready
            self.board.ready_off = away
            percent = int((self._dev or {}).get("osd_alpha", 90))
            self.board.plate_alpha = max(0, min(255, int(round(percent / 100.0 * 255))))

    def _style_titles(self):
        spec = _dev_values(self.app.store.data["appearance"], self._dev)["titles"]
        theme = _shown_theme(self.app.store.data["appearance"].get("theme"))
        ink = _dev_ink(spec, theme)
        css = "background: transparent; font-size: {}pt; font-weight: {};".format(
            int(spec.get("size") or 11),
            700 if spec.get("bold", True) else 400,
        )
        if spec.get("family"):
            css += ' font-family: "{}";'.format(spec["family"])
        if ink:
            css += " color: {};".format(ink)
        for label in (self.users_title, self.playlist_title, self.chat_title):
            label.setStyleSheet(css)

    def set_player(self, player):
        listener = getattr(player, "_listener", None) if player is not None else None
        self.ctl = getattr(listener, "mpvpipe", None)
        self._apply_volume_max()
        self._apply_subtitles()
        self._apply_youtube_quality()
        self._apply_debug_mode(bool(self.app.store.data["appearance"].get("debugMode")))

    def _apply_debug_mode(self, enabled):
        flag = bool(enabled)
        diag.set_enabled(flag, app=getattr(self, "app", None), window=self)
        if hasattr(self.video, "set_debug_mode"):
            self.video.set_debug_mode(flag)

    def _apply_proxy_options(self, proxy_url):
        self._set("ytdl", "no" if proxy_url is None else "yes")
        if proxy_url is not None:
            self._set("ytdl-raw-options", playback_options(proxy_url))

    def _apply_youtube_quality(self):
        height = self.app.store.data["appearance"].get("youtubeQuality")
        selected = youtube_format(height)
        resolver = getattr(self.app, "resolver", None)
        if resolver is not None:
            resolver.set_quality(height)
        if self.ctl is not None:
            self._set("ytdl-format", selected)
        elif self.video.mpv is not None:
            self.video.mpv.ytdl_format = selected
        proxy_mgr = getattr(self.app, "proxy", None)
        if proxy_mgr is not None and self.ctl is not None:
            self._apply_proxy_options(_proxy_url(proxy_mgr))

    def _apply_subtitles(self):
        if self.ctl is None:
            return
        look = self.app.store.data["appearance"]
        theme = _shown_theme(look.get("theme"))
        dev = _dev_values(look, self._dev)["sub"]
        family = font_name(dev["family"])
        size = dev["size"]
        color = hex_color(_dev_ink(dev, theme), "#FFFFFF")
        bold = "yes" if dev["bold"] else "no"
        self._set("sub-font", family)
        self._set("sub-font-size", size)
        self._set("sub-bold", bold)
        self._set("sub-color", "#FF" + color[1:])
        self._set("sub-ass-override", "force")

    def set_panel(self, open_, animate=True):
        open_ = bool(open_)
        was_open = self._panel_open
        if was_open == open_:
            if open_ and not self._bar_open:
                self._set_bar(True)
            else:
                self._place_overlays()
            return
        self._panel_open = open_
        self.room.setChecked(open_)
        if was_open and not open_:
            self._last_move = time.monotonic()
        self._slide_panel(animate)
        if open_ and not self._bar_open:
            self._set_bar(True)
        else:
            self._place_overlays()

    def _bar_rect(self):
        width = self.stage.width()
        height = self.stage.height()
        inset = self._bar_height()
        gap = FLOAT_GAP if self._is_modern() else 0
        side = max(gap, int(round(width * self._bar_cut() / 100.0)))
        # Fixed-size controls must fit even when the floating bar is narrow.
        minimum = max(self.bar.layout().minimumSize().width(), int(self._dev.get("bar_min", 500)))
        side = max(0, min(side, (width - minimum) // 2))
        return QRect(side, max(0, height - inset - gap), max(1, width - side * 2), inset)

    def _panel_left(self):
        return self.app.store.data["appearance"].get("mainPanel") == "left"

    def _panel_rect(self):
        width = self.stage.width()
        height = self.stage.height()
        inset = self._bar_height()
        gap = FLOAT_GAP if self._is_modern() else 0
        lift = POP_GAP if gap else 0
        panel_width = self._panel_span(width)
        panel_height = max(0, height - inset - gap - lift - gap)
        x = gap if self._panel_left() else max(0, width - panel_width - gap)
        return QRect(x, gap, panel_width, panel_height)

    def _slide_panel(self, animate):
        end = self._panel_rect()
        self.panel.setGeometry(end)
        self.panel.setVisible(self._panel_open)

    def _slide_bar(self, animate):
        end = self._bar_rect()
        self.bar.setGeometry(end)
        self.bar.setVisible(self._bar_open)

    def _panel_span(self, width):
        room = max(PANEL_MIN, width - 80)
        return max(PANEL_MIN, min(self._panel_width, PANEL_MAX, room))

    def _press_edge(self, event):
        if not self.isFullScreen():
            return False
        if event.button() != Qt.MouseButton.LeftButton:
            return False
        if self._panel_open and self.panel.rect().contains(self.panel.mapFromGlobal(event.globalPosition().toPoint())):
            return False
        screen = self.screen()
        if screen is None:
            return False
        x = event.globalPosition().x()
        if screen.geometry().left() + EDGE_PX <= x < screen.geometry().right() - (EDGE_PX - 1):
            return False
        self.set_panel(not self._panel_open)
        return True

    def _press_grip(self, watched, event):
        if not self._panel_open:
            return False
        if event.button() != Qt.MouseButton.LeftButton:
            return False
        local = self.panel.mapFromGlobal(event.globalPosition().toPoint())
        origin = event.globalPosition().toPoint()
        if watched is self.panel and self.panel.height() - GRIP_PX <= local.y() < self.panel.height():
            self._grip = ("height", origin, self.chat.height())
        elif watched is self.panel and self._width_grip(local):
            self._grip = ("width", origin, self._panel_width)
        elif self._dev.get("panel_drag", True) and watched in (
                self.panel, self.banner, getattr(self, "proxy_banner", None),
                self.users_title, self.playlist_title, self.chat_title):
            self._grip = ("move", origin, self.panel.pos(), watched)
        else:
            return False
        self._grip_moved = False
        self.panel.grabMouse()
        return True

    def _drag_grip(self, event):
        mode, origin, initial, *_ = self._grip
        delta = event.globalPosition().toPoint() - origin
        if not self._grip_moved and delta.manhattanLength() < QApplication.startDragDistance():
            return
        self._grip_moved = True
        if mode == "width":
            delta_x = delta.x() if self._panel_left() else -delta.x()
            self._panel_width = bounded_panel(initial + delta_x)
        elif mode == "height":
            cap = max(1, min(2160, initial + delta.y()))
            if cap == 340:
                self._dev.pop("chat_max", None)
            else:
                self._dev["chat_max"] = cap
        else:
            self._panel_pos = initial + delta
            self.panel.setCursor(Qt.CursorShape.ArrowCursor)
        self._place_overlays()

    def _release_grip(self, click_banner=True):
        grip = self._grip
        self._grip = None
        self.panel.releaseMouse()
        self.panel.unsetCursor()
        if self._grip_moved:
            if grip[0] == "width":
                self._save_panel_width()
            elif grip[0] == "height":
                self.app.store.data["appearance"]["dev"] = deepcopy(self._dev)
                self.app.store.save()
        elif click_banner and grip[0] == "move" and grip[3] in (self.banner, getattr(self, "proxy_banner", None)):
            grip[3].clicked.emit()

    def _reset_panel_position(self):
        self._panel_pos = None
        self._place_overlays()

    def _position_panel(self):
        bounds = self._panel_rect()
        x = bounds.x()
        y = bounds.y()
        if self._dev.get("panel_center", True):
            y += max(0, (bounds.height() - self.panel.height()) // 2)
        home = QPoint(x, y)
        manual = self._dev.get("panel_drag", True) and self._panel_pos is not None
        if manual:
            x, y = self._panel_pos.x(), self._panel_pos.y()
        gap = FLOAT_GAP if self._is_modern() else 0
        x = max(gap, min(x, self.stage.width() - self.panel.width() - gap))
        y = max(bounds.y(), min(y, bounds.bottom() + 1 - self.panel.height()))
        self.panel.move(x, y)
        moved = manual and self.panel.pos() != home
        if not moved:
            self._panel_pos = None
        if self.panel_home.isHidden() == moved:
            self.panel_home.setVisible(moved)
            self.panel.layout().activate()

    def _save_panel_width(self):
        self.app.store.data["appearance"]["panelWidth"] = bounded_panel(self._panel_width)
        self._dev.pop("panel", None)
        self.app.store.data["appearance"]["dev"] = deepcopy(self._dev)
        self.app.store.save()

    def _width_grip(self, point):
        distance = self.panel.width() - 1 - point.x() if self._panel_left() else point.x()
        return 0 <= distance <= GRIP_PX

    def _grip_cursor(self, event):
        local = self.panel.mapFromGlobal(event.globalPosition().toPoint())
        if self.panel.height() - GRIP_PX <= local.y() < self.panel.height():
            self.panel.setCursor(Qt.CursorShape.SizeVerCursor)
        elif self._width_grip(local):
            self.panel.setCursor(Qt.CursorShape.SizeHorCursor)
        else:
            self.panel.unsetCursor()

    def _on_system_theme(self, *_args):
        if self.app.store.data["appearance"].get("theme") == "auto":
            self.apply_theme()

    def _toggle_room(self):
        self.set_panel(not self._panel_open)

    def _set_bar(self, open_):
        if self._panel_open or self._chat_open or self._volume_open or self._tracks_open or self._quality_open:
            open_ = True
        if open_ == self._bar_open:
            return
        self._bar_open = open_
        self._slide_bar(True)
        self._place_overlays()

    def _toggle_chat_field(self):
        if self._chat_open:
            self._close_chat_field()
            return
        self._open_chat_field()

    def _enter_chat(self):
        if not (self._chat_open and self.chat_line.isVisible()):
            self._open_chat_field()
            return
        if not self.bar_message.hasFocus():
            self.chat_line.raise_()
            self.bar_message.setFocus()
            return
        self._send_bar_chat()

    def _open_chat_field(self):
        self._chat_open = True
        self.chat_btn.setChecked(True)
        self._set_bar(True)
        self._place_overlays()
        self.bar_message.setFocus()
        self._arm_chat_timer()

    def _close_chat_field(self):
        self._chat_open = False
        self.chat_btn.setChecked(False)
        self._chat_timer.stop()
        self._last_move = time.monotonic()
        self._place_overlays()

    def _close_chat_if_empty(self):
        if self._chat_open and not self.bar_message.text().strip():
            self._close_chat_field()

    def _arm_chat_timer(self, *_args):
        if not self._chat_open:
            return
        if self.bar_message.text().strip():
            self._chat_timer.stop()
            return
        self._chat_timer.start(5000)

    def _lock_volume_digits(self):
        if not hasattr(self, "volume_text"):
            return
        metrics = QFontMetrics(self.volume_text.font())
        width = max(metrics.horizontalAdvance(str(level)) for level in range(VOLUME_MAX + 1))
        self.volume_text.setFixedWidth(width)
        if hasattr(self, "volume_readout"):
            self.volume_readout.setFixedWidth(width)

    def _show_volume(self, level):
        if self._muted:
            self._set_muted(False)
        ceiling = self._volume_ceiling()
        level = max(0, min(ceiling, int(level)))
        if self.volume.maximum() != ceiling:
            self.volume.setRange(0, ceiling)
        self.volume.blockSignals(True)
        self.volume.setValue(level)
        self.volume.blockSignals(False)
        self.volume_text.setText(str(level))
        self._sync_volume_slider(level)
        if self._pip:
            return
        self._volume_until = time.monotonic() + VOLUME_LIFE
        if self._volume_overlay() == "vertical":
            self.volume_box.hide()
            self._volume_flash = True
            self._place_overlays()
            return
        self._volume_flash = False
        if not self._volume_open:
            self.volume_pop.hide()
        self.volume_box.show()
        self.volume_box.raise_()

    def _toggle_mute(self):
        self._set_muted(not self._muted)

    def _set_muted(self, muted):
        self._muted = bool(muted)
        self._set("mute", "yes" if self._muted else "no")
        for button in (self.mute_h, self.mute_v):
            button.blockSignals(True)
            button.setChecked(self._muted)
            button.blockSignals(False)
            button.update()
        self._refresh_speaker()

    def _volume_overlay(self):
        mode = self.app.store.data["appearance"].get("volumeOverlay") or "horizontal"
        return "vertical" if mode == "vertical" else "horizontal"

    def _saved_volume_max(self):
        return _volume_limit(self.app.store.data["appearance"].get("volumeMax", 100))

    def _apply_volume_max(self):
        ceiling = self._saved_volume_max()
        self._set("volume-max", ceiling)
        if hasattr(self, "volume"):
            self.volume.setRange(0, ceiling)
        if hasattr(self, "volume_slider"):
            self.volume_slider.blockSignals(True)
            self.volume_slider.setRange(0, ceiling)
            self.volume_slider.blockSignals(False)
        raw = self._get("volume")
        try:
            level = int(round(float(raw)))
        except (TypeError, ValueError):
            return
        if level > ceiling:
            self._set("volume", ceiling)
            level = ceiling
        if hasattr(self, "volume"):
            self.volume.blockSignals(True)
            self.volume.setValue(level)
            self.volume.blockSignals(False)
            self.volume_text.setText(str(level))
        self._sync_volume_slider(level)

    def _volume_ceiling(self):
        raw = self._get("volume-max")
        try:
            value = int(round(float(raw)))
        except (TypeError, ValueError):
            value = self._saved_volume_max()
        return max(100, min(VOLUME_MAX, value))

    def _typing(self):
        widget = QApplication.focusWidget()
        if isinstance(widget, (QLineEdit, QSpinBox)):
            return True
        return isinstance(widget, QTextEdit) and not widget.isReadOnly()

    def _player_key(self, event):
        if QApplication.activeModalWidget() is not None or QApplication.activePopupWidget() is not None:
            return False
        if self._typing():
            return False
        key = int(event.key())
        if key == int(Qt.Key.Key_Space):
            if not event.isAutoRepeat():
                if self._connected and not self.ready.isChecked():
                    self._toggle_ready()
                else:
                    self._toggle_pause()
            return True
        # XKB adds eight to Linux key codes, independently of the layout.
        physical = event.nativeScanCode() if QGuiApplication.platformName() in ("xcb", "wayland", "wayland-egl") else 0
        if key == int(Qt.Key.Key_P) or physical == 33:
            if not event.isAutoRepeat():
                if self._pip:
                    self._leave_pip()
                else:
                    self._enter_pip()
            return True
        if key == int(Qt.Key.Key_M) or physical == 58:
            if not event.isAutoRepeat():
                self._toggle_mute()
            return True
        if key == int(Qt.Key.Key_R) or physical == 27:
            if not event.isAutoRepeat():
                self._repeat = (self._repeat + 1) % 3
                self._refresh_osd()
            return True
        if key in (int(Qt.Key.Key_Return), int(Qt.Key.Key_Enter)):
            if not event.isAutoRepeat():
                self._enter_chat()
            return True
        return self._on_arrow(key)

    def keyPressEvent(self, event):
        if not self._typing() and self._on_arrow(int(event.key())):
            event.accept()
            return
        super().keyPressEvent(event)

    def _on_arrow(self, key):
        if self._typing():
            return False
        if key == int(Qt.Key.Key_Left):
            self._seek_by(-5)
        elif key == int(Qt.Key.Key_Right):
            self._seek_by(5)
        elif key == int(Qt.Key.Key_Up):
            self._volume_step(10)
        elif key == int(Qt.Key.Key_Down):
            self._volume_step(-10)
        else:
            return False
        return True

    def _seek_by(self, delta):
        shown = self._shown_position() + delta
        if self._duration > 0:
            shown = min(self._duration, shown)
        shown = max(0.0, shown)
        self._pos_at = shown
        self._pos_when = time.monotonic()
        self._cmd("seek", str(delta), "relative")
        self._move_knob()

    def _volume_step(self, delta):
        ceiling = self._volume_ceiling()
        raw = self._get("volume")
        try:
            level = int(round(float(raw)))
        except (TypeError, ValueError):
            level = 0
        level = max(0, min(ceiling, level + int(delta)))
        self._set("volume", level)
        self._show_volume(level)

    def _place_edge_scrolls(self):
        if not hasattr(self, "user_scroll") or not self._panel_open:
            return
        layout = self.panel.layout()
        if layout is not None:
            layout.activate()
        box = self.room_users.geometry()
        self.user_scroll.setGeometry(box.x() + 8, box.bottom() + 1, max(12, box.width() - 16), 3)
        for widget, bar in ((self.files, self.file_scroll), (self.chat, self.chat_scroll)):
            geo = widget.geometry()
            bar.setGeometry(geo.right() + 1, geo.y() + 6, 3, max(12, geo.height() - 12))
        for bar in (self.user_scroll, self.file_scroll, self.chat_scroll):
            if bar.isVisible():
                bar.raise_()

    def _same_media(self, first, second):
        first = str(first or "")
        second = str(second or "")
        if not first or not second:
            return False
        if first == second:
            return True
        yt_first = video_url(first)
        yt_second = video_url(second)
        if yt_first or yt_second:
            return bool(yt_first and yt_first == yt_second)
        p_first = Path(first)
        p_second = Path(second)
        if p_first.parent == Path(".") or p_second.parent == Path("."):
            return p_first.name == p_second.name
        return os.path.normpath(first) == os.path.normpath(second)

    def _toggle_pause(self):
        loaded = str(self._get("path") or "")
        wanted = self._current_path
        if wanted and not self._same_media(loaded, wanted):
            self._play_path(wanted, start=True)
            return
        self._hold_pause = None
        eof = self._get("eof-reached")
        if eof in (True, "yes", "true", 1) and len(self._playlist) == 1:
            self._restart_current()
            return
        self._cmd("cycle", "pause")

    def _restart_current(self):
        self._arm_play = None
        self._hold_pause = None
        self._cmd("seek", "0", "absolute")
        self._set("pause", "no")
        self._paused = False
        self._pos_at = 0
        self._pos_when = time.monotonic()
        self._eof_seen = True

    def _pick_files(self):
        files, _ = QFileDialog.getOpenFileNames(self, tr(118))
        self._add_dropped(files)

    def _choose_drop_folder(self, folder):
        dialog = QFileDialog(self, trf(169, folder.name or str(folder)))
        dialog.setFileMode(QFileDialog.FileMode.Directory)
        dialog.setOption(QFileDialog.Option.ShowDirsOnly)
        # Set the portal's initial folder after Qt's local path lookup.
        dialog.setDirectory(str(folder))
        try:
            if dialog.exec() == QDialog.DialogCode.Accepted:
                return next(iter(dialog.selectedFiles()), "")
            return ""
        finally:
            dialog.deleteLater()

    def _open_drop(self, paths):
        def readable(path):
            try:
                return path.is_file() and os.access(path, os.R_OK)
            except OSError:
                return False

        wanted = []
        folders = {}
        choose_files = not paths
        sandbox = bool(os.environ.get("FLATPAK_ID"))
        documents = Path(os.environ.get("XDG_RUNTIME_DIR") or "/run/user/{}".format(os.getuid())) / "doc"
        for item in paths:
            if item.startswith(("http://", "https://")):
                wanted.append(item)
                continue
            path = Path(item)
            if readable(path):
                wanted.append(str(path))
            elif sandbox and not path.is_relative_to(documents) and not path.is_relative_to("/run/flatpak/doc"):
                folders.setdefault(path.parent, []).append(path.name)
            else:
                choose_files = True

        initial_folder = ""
        for folder, names in folders.items():
            selection = self._choose_drop_folder(folder)
            if not selection:
                continue
            initial_folder = selection
            for name in names:
                path = Path(selection) / name
                if readable(path):
                    wanted.append(str(path))
                else:
                    choose_files = True

        if choose_files:
            selected, _ = QFileDialog.getOpenFileNames(self, tr(170), initial_folder)
            if selected:
                accessible = [path for path in selected if readable(Path(path))]
                if len(accessible) != len(selected):
                    QMessageBox.warning(self, tr(170), tr_error(172))
                wanted.extend(accessible)
        if wanted:
            self._add_dropped(wanted)

    def _pick_link(self):
        dialog = QDialog(self)
        dialog.setWindowTitle(tr(119))
        layout = QVBoxLayout(dialog)
        field = QLineEdit()
        field.setPlaceholderText("https://www.youtube.com/watch?v=…")
        field.setAccessibleName(tr(119))
        field.setMaxLength(4096)
        layout.addWidget(field)
        buttons = QHBoxLayout()
        ok = QPushButton(tr(43))
        cancel = QPushButton(tr(44))
        self._ok_button = ok
        self._cancel_button = cancel
        ok.setDefault(True)
        ok.setEnabled(False)
        cancel.setAutoDefault(False)
        buttons.addWidget(ok, 1)
        buttons.addWidget(cancel, 1)
        field.textChanged.connect(lambda text: ok.setEnabled(bool(video_url(text))))
        ok.clicked.connect(dialog.accept)
        cancel.clicked.connect(dialog.reject)
        layout.addLayout(buttons)
        dialog.resize(390, dialog.sizeHint().height())
        field.setFocus()
        try:
            if dialog.exec() == QDialog.DialogCode.Accepted:
                url = video_url(field.text())
                if url:
                    self._add_dropped([url])
        finally:
            dialog.deleteLater()

    def _can_share_youtube(self):
        client = getattr(self.app, "client", None)
        running = client is not None and getattr(client, "_running", False)
        return bool(self._connected and running and video_url(self._current_path))

    def _refresh_share_button(self):
        if hasattr(self, "share_link"):
            self.share_link.setEnabled(self._can_share_youtube())

    def _shared_youtube_label(self, url):
        title = next((item["name"] for item in self._playlist
                      if item["path"] == url and not video_url(item["name"])), "")
        if not title and url == self._stream[0]:
            title = self._stream[1] or ""
        if not title:
            title = next((person.get("title") or "" for person in getattr(self, "_users", [])
                          if person.get("youtube") == url and person.get("title")), "")
        return title or url

    def _share_current_youtube(self):
        if not self._can_share_youtube():
            return
        url = video_url(self._current_path)
        self.app.on_command({"c": "share-youtube", "url": url})

    def _on_shared_youtube(self, event):
        url = video_url(event.get("url"))
        if not url:
            return
        user = str(event.get("user") or "").strip() or "?"
        label = self._shared_youtube_label(url)
        self._add_dropped([url])
        self._add_chat("", tr(202).format(user, label))

    def _fetch_youtube_title(self, url):
        resolver = getattr(self.app, "resolver", None)
        if resolver is not None:
            resolver.prefetch(url, on_title=self.youtubeTitleReady.emit)
            return
        if url in self._title_requests:
            return
        query = urlencode({"url": url, "format": "json"})
        request = QNetworkRequest(QUrl("https://www.youtube.com/oembed?" + query))
        request.setTransferTimeout(8000)
        reply = self._youtube_network.get(request)
        self._title_requests[url] = reply
        reply.finished.connect(lambda: self._youtube_title_received(url, reply))

    def _youtube_title_received(self, url, reply):
        self._title_requests.pop(url, None)
        try:
            if reply.error() == QNetworkReply.NetworkError.NoError:
                data = json.loads(bytes(reply.read(16384)))
                if isinstance(data, dict):
                    self._rename_youtube(url, stream_title(data.get("title")))
        except (ValueError, UnicodeError):
            pass
        finally:
            reply.deleteLater()

    def _rename_youtube(self, url, title):
        if not title:
            return
        for item in self._playlist:
            if item["path"] == url and item["name"] != title:
                item["name"] = title
                self._refresh_files()
                if url == video_url(self._current_path):
                    self._refresh_youtube(url)
                break

    def _add_dropped(self, paths):
        batch = []
        known = {item["path"] for item in self._playlist}
        for path in paths:
            url = video_url(path)
            path = url or path
            if not path or path in known:
                continue
            batch.append({"path": path, "name": url or Path(path).name})
            known.add(path)
        batch.sort(key=lambda item: _natural(item["name"]))
        fresh = not self._playlist
        self._playlist.extend(batch)
        for item in batch:
            if video_url(item["path"]):
                self._fetch_youtube_title(item["path"])
        if not batch:
            self._refresh_files()
            return
        if fresh:
            # Open paused so the room sees the file. Do not start playback.
            self._play_path(batch[0]["path"], start=False)
            return
        self._refresh_files()

    def _play_path(self, path, start=False):
        for slider in (self.slider, self._pip_window.progress):
            slider.set_buffered([], 0)
        if path != self._current_path and (self._tracks_open or self._quality_open):
            self._close_popups(None)
        self._current_path = path
        self._eof_seen = True
        self._paused = not start
        self._pos_at = 0
        self._pos_when = time.monotonic()
        self._arm_play = path if start else None
        self._hold_pause = None if start else path
        resolver = getattr(self.app, "resolver", None)
        if not video_url(path) and getattr(self.app, "stream_proxy", None) is not None:
            self.app.stream_proxy.activate({})
        if resolver is not None and video_url(path) and hasattr(self.video, "set_resolved"):
            payload = resolver.get_cached_payload(path)
            self.video.set_resolved(json.dumps(payload, ensure_ascii=False) if payload else "")
        client = getattr(self.app, "client", None)
        player = getattr(client, "_player", None) if client is not None else None
        diag.log("player", "open path", path=sanitize_url(path), start=start, syncplay=bool(player is not None))
        if player is not None:
            from twisted.internet import reactor
            reactor.callFromThread(client.openFile, path, True)
        elif self.video.mpv is not None:
            try:
                # mpv 0.38+ takes the playlist index before per-file options.
                self.video.mpv.command("loadfile", path, "replace", -1,
                                       "start=0" if start else "pause=yes")
            except Exception:
                self._arm_play = self._hold_pause = None
                self._set_status(tr_error(206))
        self._refresh_files()
        self._refresh_youtube(video_url(path))

    def _remove_file(self, path):
        if not path:
            return
        was_current = path == self._current_path
        index = next((i for i, item in enumerate(self._playlist) if item["path"] == path), -1)
        self._playlist = [item for item in self._playlist if item["path"] != path]
        if not was_current:
            self._refresh_files()
            return
        if not self._playlist:
            self._current_path = ""
            self._arm_play = self._hold_pause = None
            self._cmd("stop")
            me = self._me()
            self._users = [{**person, "file": "", "size": None, "duration": None,
                            "youtube": "", "title": "", "height": 0}
                           if person["name"] == me else person for person in self._users]
            self._refresh_youtube("")
            client = getattr(self.app, "client", None)
            if client is not None and hasattr(client, "clear_file"):
                from twisted.internet import reactor
                reactor.callFromThread(client.clear_file)
            self._refresh_files()
            return
        nxt = min(max(index, 0), len(self._playlist) - 1)
        self._play_path(self._playlist[nxt]["path"], start=True)

    def _reorder_file(self, path, dest):
        index = next((i for i, item in enumerate(self._playlist) if item["path"] == path), -1)
        if index < 0:
            return
        move_entry(self._playlist, index, dest)
        self._refresh_files()

    def _advance(self):
        index = next((i for i, item in enumerate(self._playlist) if item["path"] == self._current_path), -1)
        if index < 0:
            return
        next_index = index if self._repeat == 1 else index + 1
        if next_index >= len(self._playlist):
            if self._repeat != 2:
                return
            next_index = 0
        auto = bool(self._repeat or self.app.store.data["appearance"].get("autoplayNext"))
        path = self._playlist[next_index]["path"]
        if path == self._current_path:
            self._restart_current()
        else:
            client = getattr(self.app, "client", None)
            if auto and getattr(client, "_player", None) is not None:
                from twisted.internet import reactor
                # Match Syncplay's advance marker so its rewind guard does not re-pause playback.
                reactor.callFromThread(setattr, client, "lastAdvanceTime", time.time())
            self._play_path(path, start=auto)

    def _refresh_files(self):
        if not hasattr(self, "files"):
            return
        appearance = self.app.store.data["appearance"]
        theme = _shown_theme(appearance.get("theme"))
        pal = _palette(theme, appearance.get("accentColor"))
        pal.update(self._face_paint(theme))
        row_h = max(24, QFontMetrics(self.files.font()).height() + 12)
        scroll = self.files.verticalScrollBar().value()
        self.files.setUpdatesEnabled(False)
        try:
            self.files.clear()
            for index, item in enumerate(self._playlist, start=1):
                row = QListWidgetItem("{}. {}".format(index, item["name"]))
                row.setSizeHint(QSize(0, row_h))
                row.setData(Qt.ItemDataRole.UserRole, item["path"])
                if item["path"] == self._current_path:
                    row.setBackground(QColor(pal["accent"]))
                    row.setForeground(QColor(pal["on_fg"]))
                self.files.addItem(row)
            self.files.set_mark(pal["accent"], pal["border"])
            resized = self._fit_playlist()
            if self._listed_path != self._current_path:
                self._center_current_file()
            elif not resized:
                self.files.verticalScrollBar().setValue(scroll)
        finally:
            self.files.setUpdatesEnabled(True)
        self._listed_path = self._current_path
        has_files = bool(self._playlist)
        self.tracks_btn.setEnabled(has_files)
        if not has_files and self._tracks_open:
            self._tracks_open = False
            self.tracks_btn.setChecked(False)
            self.tracks_pop.hide()
        self._refresh_share_button()
        self._place_edge_scrolls()

    def _fit_playlist(self):
        if not hasattr(self, "chat"):
            return False
        layout = self.panel.layout()
        chat_max = int(self._dev.get("chat_max", 340) or 16777215)
        self.chat.setMaximumHeight(chat_max)
        margins = layout.contentsMargins()
        visible = [layout.itemAt(index) for index in range(layout.count()) if not layout.itemAt(index).isEmpty()]
        fixed = 0
        width = max(1, self.panel.width() - margins.left() - margins.right())
        for item in visible:
            if item.widget() in (self.files, self.chat):
                continue
            fixed += max(item.minimumSize().height(), item.heightForWidth(width) if item.hasHeightForWidth() else 0)
        panel_height = self._panel_rect().height()
        available = panel_height - margins.top() - margins.bottom() - fixed
        gaps = max(0, len(visible) - 1)
        chat_min = min(chat_max, max(self.chat.minimumSizeHint().height(), QFontMetrics(self.chat.font()).lineSpacing() * 3 + 12))
        row_h = max(24, QFontMetrics(self.files.font()).height() + 12)
        frame = self.files.frameWidth() * 2
        # Tighten gaps before dropping rows on short screens with tall fonts.
        needed = 3 * row_h + frame + min(chat_max, self.chat.minimumSizeHint().height())
        spacing = 8 if available >= needed + 8 * gaps else 6
        if layout.spacing() != spacing:
            layout.setSpacing(spacing)
        available -= spacing * gaps
        minimum = 3 if available >= needed else 1
        rows = min(12, max(3, self.files.count()), max(minimum, (available - chat_min - frame) // row_h))
        height = rows * row_h + frame
        changed = self.files.height() != height
        self.files.setFixedHeight(height)
        unused = max(0, available - height - chat_max)
        self.panel.resize(self.panel.width(), panel_height - unused)
        layout.activate()
        self._position_panel()
        if changed:
            self._center_current_file()
        return changed

    def _center_current_file(self):
        self.files.doItemsLayout()
        if self.files.verticalScrollBar().maximum() <= 0:
            return
        for index in range(self.files.count()):
            item = self.files.item(index)
            if item.data(Qt.ItemDataRole.UserRole) == self._current_path:
                rows = max(1, self.files.viewport().height() // max(1, item.sizeHint().height()))
                self.files.verticalScrollBar().setValue(index - (rows - 1) // 2)
                break

    def _toggle_ready(self):
        client = getattr(self.app, "client", None)
        if client is None:
            return
        from twisted.internet import reactor
        reactor.callFromThread(client.toggleReady)

    def _toggle_full(self):
        if self._pip:
            self._leave_pip()
            return
        if self.isFullScreen():
            self.showNormal()
        else:
            self.showFullScreen()

    def _seek_released(self, slider=None):
        if self._duration <= 0:
            return
        slider = self.slider if slider is None else slider
        at = self._duration * (slider.value() / float(SEEK_STEPS))
        self._pos_at = at
        self._pos_when = time.monotonic()
        self._cmd("seek", str(at), "absolute")
        self._move_knob()

    def _connection_changed(self, values):
        old = self.app.store.data["connection"]

        def norm(key, value):
            if key == "port":
                try:
                    return int(value)
                except (TypeError, ValueError):
                    return 8999
            return str(value or "")

        return any(norm(key, old.get(key)) != norm(key, values.get(key)) for key in ("host", "port", "name", "password", "room"))

    def _mark(self, widget, number, kind="text"):
        widget.setProperty("phrase", int(number))
        widget.setProperty("phraseKind", kind)
        self._apply_phrase(widget, number)

    def _apply_phrase(self, widget, number):
        shown = tr(number)
        if widget.property("phraseKind") == "placeholder":
            widget.setPlaceholderText(shown)
        else:
            widget.setText(shown)

    def _retranslate(self):
        self._pip_window.progress.setToolTip(tr(164))
        self._pip_window.progress.setAccessibleName(tr(164))
        self.pip_return.setToolTip(tr(158))
        self.pip_return.setAccessibleName(tr(158))
        for button, phrase in ((self._pip_window.back, 162), (self._pip_window.forward, 163)):
            button.setToolTip(tr(phrase))
            button.setAccessibleName(tr(phrase))
        self._pip_window.setWindowTitle(APP_NAME + " — " + tr(159))
        self._pip_window.close_button.setToolTip(tr(140))
        self._pip_window.close_button.setAccessibleName(tr(140))
        self.panel_home.setToolTip(tr(114))
        self.panel_home.setAccessibleName(tr(114))
        self._translate_media_buttons()
        for widget in self.findChildren(QWidget):
            number = widget.property("phrase")
            if number:
                self._apply_phrase(widget, number)
        self._refresh_banner()
        if self._tracks_open:
            self._fill_tracks()
        if self._quality_open:
            self._fill_quality()

    def _translate_media_buttons(self):
        for button, phrase in ((self.files_add, 118), (self.link_add, 119), (self.share_link, 201), (self.quality_btn, 120)):
            button.setToolTip(tr(phrase))
            button.setAccessibleName(tr(phrase))

    def _open_settings(self, page=1):
        dialog = SettingsDialog(
            self.app.store.data["appearance"],
            self.app.store.data["connection"],
            self,
            page,
        )
        try:
            result = dialog.exec()
        finally:
            dialog.deleteLater()
        if result != QDialog.DialogCode.Accepted or not dialog.appearance:
            return
        before = deepcopy(self.app.store.data["appearance"])
        self.app.on_command({"c": "appearance", **dialog.appearance})
        after = self.app.store.data["appearance"]
        if any(before.get(key) != after.get(key) for key in (
                "theme", "style", "accentColor", "accentColor2", "uiFontSize",
                "chatFontSize", "subFont", "subFontSize", "subColor", "mainPanel")):
            self.apply_theme()
        if before.get("youtubeQuality") != after.get("youtubeQuality"):
            self._apply_youtube_quality()
        if before.get("volumeMax") != after.get("volumeMax"):
            self._apply_volume_max()
        if before.get("language") != after.get("language"):
            self._retranslate()
        if before.get("panelWidth") != after.get("panelWidth") and "panel" not in self._dev:
            self._panel_width = bounded_panel(after["panelWidth"])
            self._place_overlays()
        if before.get("debugMode") != after.get("debugMode"):
            self._apply_debug_mode(bool(after.get("debugMode")))
        if dialog.connection and (dialog.wants_connect or self._connection_changed(dialog.connection)):
            self.app.on_command({"c": "connect", **dialog.connection})
            self._refresh_banner()

    def _send_bar_chat(self):
        text = self.bar_message.text().strip()
        if not text:
            self._close_chat_field()
            return
        client = getattr(self.app, "client", None)
        running = client is not None and getattr(client, "_running", False)
        if not self._connected or not running:
            self._chat_held = True
            self._refresh_banner()
            return
        self._chat_held = False
        self.app.on_command({"c": "chat", "text": text})
        self.bar_message.clear()
        self._close_chat_field()

    def _reconnect(self):
        conn = self.app.store.data["connection"]
        self._failed = False
        self.app.on_command({
            "c": "connect",
            "host": conn.get("host") or "",
            "port": conn.get("port") or "",
            "name": conn.get("name") or "",
            "password": conn.get("password") or "",
            "room": conn.get("room") or "",
        })
        self._refresh_banner()

    def _open_proxy(self, parent=None):
        proxy_mgr = getattr(self.app, "proxy", None)
        dialog = ProxyConnect(proxy_mgr, parent or self)
        dialog.saved.connect(lambda settings: self.app.on_command({"c": "proxy", "settings": settings}))
        try:
            dialog.exec()
        finally:
            dialog.deleteLater()

    def _get(self, name):
        if hasattr(self.video, "cached"):
            hit, value = self.video.cached(name)
            if hit:
                return value
        if not self.ctl:
            return None
        try:
            return self.ctl.command("get_property", name)
        except Exception:
            return None

    def _set(self, name, value):
        if not self.ctl:
            return
        try:
            self.ctl.command("set_property", name, value)
        except Exception:
            pass

    def _cmd(self, *args):
        if not self.ctl:
            return
        try:
            self.ctl.command(*args)
        except Exception:
            pass

    def _tick(self):
        if self.video.error:
            self._set_status(self.video.error)
        self._follow_cursor()
        if self.volume_box.isVisible() and time.monotonic() >= self._volume_until:
            self.volume_box.hide()
        if self._volume_flash and time.monotonic() >= self._volume_until:
            self._volume_flash = False
            if not self._volume_open:
                self.volume_pop.hide()
        self._read_events()
        self._refresh_banner()
        self._refresh_transport()
        self._refresh_osd()

    def _follow_cursor(self):
        if self._panel_open or self._chat_open:
            self._set_bar(True)
            return
        pos = QCursor.pos()
        inside = self.rect().contains(self.mapFromGlobal(pos))
        if inside and pos != self._last_cursor:
            self._last_cursor = pos
            self._last_move = time.monotonic()
        over_bar = self.bar.rect().contains(self.bar.mapFromGlobal(pos))
        show = over_bar or (time.monotonic() - self._last_move) < HIDE_AFTER
        self._set_bar(show)

    def _read_events(self):
        events, self._bridge_pos = self.app.bridge.read_new(self._bridge_pos)
        for event in events:
            kind = event.get("e")
            if kind == "conn":
                self._on_conn(event)
            elif kind == "chat":
                self._add_chat(event.get("user") or "", event.get("text") or "")
            elif kind == "chat-local":
                self._add_chat("", event.get("text") or "")
            elif kind == "users":
                self._on_users(event)
            elif kind == "proxy":
                self._on_proxy(event)
            elif kind == "share-result":
                if event.get("sent"):
                    self._add_chat("", trf(203, self._shared_youtube_label(event["url"])))
                else:
                    self._add_chat("", tr_error(204))
            elif kind == "shared-youtube":
                self._on_shared_youtube(event)
            elif kind == "youtube-error":
                if event.get("auth"):
                    self._youtube_auth_required()
                elif event.get("detail"):
                    self._youtube_load_failed(event["detail"])

    def _on_proxy(self, event):
        self._proxy_state = event.get("state") or "off"
        self._proxy_text = event.get("text") or ""
        proxy_mgr = getattr(self.app, "proxy", None)
        if proxy_mgr is not None and self.ctl is not None:
            self._apply_proxy_options(_proxy_url(proxy_mgr))
        self._refresh_banner()

    def _on_conn(self, event):
        state = event.get("state") or ""
        diag.log("syncplay", "conn state", state=state, text=event.get("text") or "")
        was = self._connected
        self._connected = state == "connected"
        self._connecting = state == "connecting"
        if not self._connected:
            self._alone_pending = False
            self._alone_until = 0.0
            self._alone_users_received = False
            self._users = []
            self._known_names = None
            self._room_names.clear()
            self._ready_until.clear()
            self._room_was_ready = False
            self.ready.setChecked(False)
            self._paint_users()
        elif not was:
            self._alone_pending = True
            self._alone_until = 0.0
            if self._alone_users_received:
                self._check_alone_on_entry()
                self._start_when_everyone_ready(self._users)
        self._failed = state == "failed"
        if state == "failed":
            self._set_status(event.get("text") or "")
        elif state in ("connected", "connecting", "disconnected"):
            self._set_status("")
        if self._connected and not was:
            self._notify_background(APP_NAME, tr(6))
        self._refresh_banner()
        if event.get("openPanel"):
            self.set_panel(True)

    def _set_status(self, text):
        self.status.setText(text or "")
        self.status.setVisible(bool(text))
        self._fit_playlist()

    def _configured(self):
        conn = self.app.store.data["connection"]
        return bool(
            str(conn.get("host") or "").strip()
            and str(conn.get("name") or "").strip()
            and str(conn.get("room") or "").strip()
        )

    def _refresh_banner(self):
        if not hasattr(self, "banner_text"):
            return
        if not self._configured():
            text, color = tr(5), "#D6B23A"
        elif self._connected:
            self._chat_held = False
            text, color = tr(6), "#3EAD62"
        elif self._connecting:
            text, color = tr(9), "#D6B23A"
        else:
            text, color = tr(7), "#C4453C"
        self.banner_text.setText(text)
        size = self.font().pointSize() - (1 if self._connected and self._configured() else 0)
        self.banner_text.setStyleSheet("color: {}; font-size: {}pt; background: transparent;".format(
            color, max(1, size)
        ))
        self.banner_dot.setStyleSheet("color: {}; background: transparent;".format(color))
        self._refresh_proxy_banner()
        self._refresh_share_button()
        self.reconnect.setVisible(bool(self._failed and self._configured()))
        self._fit_playlist()

    def _refresh_proxy_banner(self):
        if not hasattr(self, "proxy_banner"):
            return
        state = getattr(self, "_proxy_state", "off")
        if state == "off":
            self.proxy_banner.hide()
            return
        color = "#3EAD62" if state == "connected" else "#D6B23A" if state == "connecting" else "#C4453C"
        self.proxy_banner_text.setText(tr(179))
        self.proxy_banner_text.setStyleSheet("color: {}; font-size: {}pt; background: transparent;".format(
            color, max(1, self.font().pointSize() - 1)
        ))
        self.proxy_banner_dot.setStyleSheet("color: {}; background: transparent;".format(color))
        self.proxy_banner.setToolTip(self._proxy_text or tr(179))
        self.proxy_banner.show()

    def _on_users(self, event):
        now = time.monotonic()
        people = []
        ready_names = set()
        for person in event.get("list") or []:
            name = str(person.get("name") or "")
            if not name:
                continue
            ready = bool(person.get("ready"))
            people.append({
                "name": name,
                "ready": ready,
                "file": str(person.get("file") or ""),
                "size": person.get("size"),
                "duration": person.get("duration"),
                "youtube": person.get("youtube") or "",
                "title": person.get("title") or "",
                "height": person.get("height") or 0,
            })
            if ready:
                ready_names.add(name)
                if name not in self._ready_until:
                    self._ready_until[name] = now + READY_LIFE
            else:
                self._ready_until.pop(name, None)
        for name in list(self._ready_until):
            if name not in ready_names:
                self._ready_until.pop(name, None)
        self._users = people
        self._alone_users_received = True
        self._check_alone_on_entry()
        me = self._me()
        self._known_names, joined = people_joined(self._known_names, [person["name"] for person in people], me)
        line = join_line(joined)
        if line:
            self._notify_background(APP_NAME, line)
        self._paint_users()
        if self._connected:
            self._start_when_everyone_ready(people)

    def _check_alone_on_entry(self):
        if not self._alone_users_received:
            return
        if len(self._users) != 1:
            self._alone_until = 0.0
        if self._alone_pending and self._connected and self._users:
            self._alone_pending = False
            if len(self._users) == 1:
                self._alone_until = time.monotonic() + CHAT_LIFE
                self._append_chat_line([{"k": "text", "v": tr(110)}])

    def _start_when_everyone_ready(self, people):
        names = {person["name"] for person in people}
        someone_left = bool(self._room_names) and bool(self._room_names - names)
        self._room_names = names
        all_ready = bool(people) and all(person["ready"] for person in people)
        if someone_left:
            self._room_was_ready = all_ready
            return
        if all_ready and not self._room_was_ready and self._connected:
            self._play_for_room()
        self._room_was_ready = all_ready

    def _play_for_room(self):
        loaded = str(self._get("path") or "")
        if not self._current_path and not loaded:
            return
        client = getattr(self.app, "client", None)
        if client is not None:
            from twisted.internet import reactor
            reactor.callFromThread(client.setPaused, False)
        self._set("pause", "no")
        self._paused = False
        self._pos_when = time.monotonic()

    def _me(self):
        client = getattr(self.app, "client", None)
        userlist = getattr(client, "userlist", None) if client is not None else None
        current = getattr(userlist, "currentUser", None) if userlist is not None else None
        username = getattr(current, "username", None) if current is not None else None
        if isinstance(username, str) and username:
            return username
        return str(self.app.store.data["connection"].get("name") or "")

    def _nick_colors(self):
        appearance = self.app.store.data["appearance"]
        theme = _shown_theme(appearance.get("theme"))
        mine = _palette(theme, appearance.get("accentColor"))["accent"]
        other = str(appearance.get("accentColor2") or "#1F6A8A")
        if len(other) != 7 or not other.startswith("#"):
            other = "#1F6A8A"
        me = self._me()
        return me, mine, other

    def _paint_users(self):
        if not hasattr(self, "room_users"):
            return
        me, mine, other = self._nick_colors()
        appearance = self.app.store.data["appearance"]
        theme = _shown_theme(appearance.get("theme"))
        pal = _palette(theme, appearance.get("accentColor"))
        pal.update(self._face_paint(theme))
        url, title, height = self._stream
        people = [
            {**person, "youtube": url, "title": title, "height": height}
            if url and person["name"] == me else person
            for person in self._users
        ]
        self.room_users.set_people(people, me, mine, other, pal["border"])
        self._fit_playlist()
        mine = next((person for person in self._users if person["name"] == me), None)
        if mine is not None and hasattr(self, "ready"):
            self.ready.blockSignals(True)
            self.ready.setChecked(bool(mine["ready"]))
            self.ready.blockSignals(False)
        self._place_edge_scrolls()

    def _paint_chat(self):
        if not hasattr(self, "chat"):
            return
        me, mine, other = self._nick_colors()
        bad = _palette(_shown_theme(self.app.store.data["appearance"].get("theme")))["bad"]
        self.chat.clear()
        for spans in self._chat_lines:
            self.chat.append(_spans_html(spans, me, mine, other, bad))

    def _append_chat_line(self, spans):
        self._chat_lines.append(spans)
        if len(self._chat_lines) > CHAT_CAP:
            del self._chat_lines[:-CHAT_CAP]
            self._paint_chat()
            return
        if not hasattr(self, "chat"):
            return
        me, mine, other = self._nick_colors()
        bad = _palette(_shown_theme(self.app.store.data["appearance"].get("theme")))["bad"]
        self.chat.append(_spans_html(spans, me, mine, other, bad))

    def _youtube_auth_required(self):
        self._add_chat("", tr_error(161, tr(15), tr(16), tr(124)))

    def _youtube_load_failed(self, detail):
        self._add_chat("", tr_error(173, detail))

    def _add_chat(self, user, text):
        if not text or (not user and _hidden_line(text)):
            return
        if (not user and self.video.youtube_auth_failed and
                text.strip().rstrip(".").casefold() == "failed to recognize file format"):
            return
        alone = not user and text.strip().rstrip(".!").casefold() in ("you're alone in the room", "you are alone in the room")
        if alone:
            self._check_alone_on_entry()
            self._refresh_osd()
            return
        if user:
            spans = [{"k": "nick", "v": user}, {"k": "text", "v": ": " + text}]
        elif re.match(r"^.+ has left\s*$", text):
            spans = [{"k": "leave", "v": text}]
        else:
            spans = _status_spans(text) or [{"k": "text", "v": text}]
            if any(span["k"] == "nick" and span["v"] in ("", "None") for span in spans):
                return
        self._append_chat_line(spans)
        if not _startup_line(text) and (user or not _PLAYING_LINE.fullmatch(" ".join(text.split()))):
            now = time.monotonic()
            if not replace_seek_toast(self._osd, spans, now, SLIDE):
                self._osd.append({"born": now, "fresh": now, "spans": spans, "leave": None})
            self._refresh_osd()
        me = self._me()
        if user and user != me:
            self._notify_background(user, text)

    def _refresh_transport(self):
        paused = self._get("pause")
        if paused is not None:
            self._paused = bool(paused)
            self.play.set_kind("play" if paused else "pause")
            self.pip_play.set_kind("play" if paused else "pause")
        try:
            self._speed = float(self._get("speed") or 1)
        except (TypeError, ValueError):
            self._speed = 1.0
        duration = self._get("duration")
        position = self._get("time-pos")
        try:
            self._duration = float(duration or 0)
        except (TypeError, ValueError):
            self._duration = 0
        self._sync_chapters()
        try:
            position = float(position or 0)
        except (TypeError, ValueError):
            position = 0
        if not any(slider.isSliderDown() for slider in (self.slider, self._pip_window.progress)):
            self._pos_at = position
            self._pos_when = time.monotonic()
        total_text = _clock(self._duration)
        if total_text != getattr(self, "_last_duration_str", None):
            self._last_duration_str = total_text
            self.total.setText(total_text)

        eof = self._get("eof-reached")
        ended = eof in (True, "yes", "true", 1) and self._duration > 0
        if ended:
            if not self._eof_seen:
                self._eof_seen = True
                self._advance()
        else:
            self._eof_seen = False
        current = self._get("path") or ""
        cache = self._get("demuxer-cache-state") if video_url(current) and current == self._current_path else None
        ranges = cache.get("seekable-ranges", []) if isinstance(cache, dict) else []
        if isinstance(cache, dict) and not any(stream.get("type") == "video" for stream in cache.get("ts-per-stream", [])):
            ranges = []
        for slider in (self.slider, self._pip_window.progress):
            slider.set_buffered(ranges, self._duration)
        if self._arm_play and self._duration > 0:
            if self._same_media(current, self._arm_play):
                self._set("pause", "no")
                self._paused = False
                self._arm_play = None
        elif self._hold_pause and self._duration > 0:
            if self._same_media(current, self._hold_pause):
                self._set("pause", "yes")
                self._paused = True
                self._hold_pause = None
        self._move_knob()
        loaded = bool(self._current_path or current)
        self._awake.set_playing(loaded and not self._paused and not ended)
        self._refresh_youtube(video_url(self._current_path or current) if self._playlist else "")
        self._apply_bar_buttons()

    def _refresh_youtube(self, url):
        pending = self._arm_play or self._hold_pause
        if pending:
            url = video_url(pending)
        loaded = bool(url) and video_url(self._get("path")) == url
        height = 0
        if loaded:
            raw_tracks = self._get("track-list")
            if url == getattr(self, "_yt_tracks_url", None) and raw_tracks is getattr(self, "_yt_tracks_raw", None):
                height = getattr(self, "_yt_tracks_height", 0)
            else:
                tracks = [track for track in raw_tracks if isinstance(track, dict)] if isinstance(raw_tracks, list) else []
                selected = next((track for track in tracks if track.get("type") == "audio" and track.get("selected")), None)
                if selected:
                    for _name, best in audio_tracks(tracks):
                        if track_language(best) == track_language(selected) and best.get("id") != selected.get("id"):
                            self._set("aid", best["id"])
                height = next((resolution(track.get("demux-h")) for track in tracks
                               if track.get("type") == "video" and track.get("selected")), 0)
                self._yt_tracks_url = url
                self._yt_tracks_raw = raw_tracks
                self._yt_tracks_height = height
            height = height or resolution(self._get("video-params/h"))
        else:
            self._yt_tracks_url = ""
            self._yt_tracks_raw = None
            self._yt_tracks_height = 0
        self.quality_btn.set_quality(height)
        title = next((item["name"] for item in self._playlist
                      if url and item["path"] == url and not video_url(item["name"])), "")
        if not title and loaded:
            title = stream_title(self._get("media-title"))
            if video_url(title) or title in (url.rsplit("=", 1)[-1], url.rsplit("/", 1)[-1]):
                title = ""
        old_url, old_title, old_height = self._stream
        if url and url == old_url:
            title = title or old_title
            height = height or old_height
        if (url, title, height) == self._stream:
            return
        self._stream = (url, title, height)
        if self._quality_open:
            if url != old_url:
                self._close_popups(None)
            else:
                self._fill_quality()
        if url:
            self._rename_youtube(url, title)
        self._paint_users()
        publish = getattr(getattr(self.app, "client", None), "set_youtube_info", None)
        if publish is not None:
            from twisted.internet import reactor
            reactor.callFromThread(publish, *self._stream)

    def _sync_chapters(self):
        raw = self._get("chapter-list") if self.ctl is not None and self._dev.get("chapters", False) else None
        times = []
        if isinstance(raw, list):
            for item in raw:
                if not isinstance(item, dict):
                    continue
                try:
                    times.append(float(item.get("time")))
                except (TypeError, ValueError):
                    continue
        key = (round(self._duration, 3), tuple(round(mark, 3) for mark in times))
        if key == getattr(self, "_chapter_key", None):
            return
        self._chapter_key = key
        for slider in (self.slider, self._pip_window.progress):
            slider.set_chapters(times, self._duration)

    def _shown_position(self):
        for slider in (self.slider, self._pip_window.progress):
            if slider.isSliderDown() and self._duration > 0:
                return self._duration * (slider.value() / float(SEEK_STEPS))
        extra = 0.0
        if not self._paused:
            extra = (time.monotonic() - self._pos_when) * self._speed
        shown = self._pos_at + extra
        if self._duration > 0:
            shown = min(self._duration, max(0.0, shown))
        return max(0.0, shown)

    def _knob_tick(self):
        if self._paused and not any(slider.isSliderDown() for slider in (self.slider, self._pip_window.progress)):
            return
        self._move_knob()

    def _move_knob(self):
        shown = self._shown_position()
        enabled = self._duration > 0
        if self._pip_window.progress.isEnabled() != enabled:
            self._pip_window.progress.setEnabled(enabled)
        value = int(round(shown / self._duration * SEEK_STEPS)) if self._duration > 0 else 0
        value = max(0, min(SEEK_STEPS, value))
        for slider in (self.slider, self._pip_window.progress):
            if not slider.isSliderDown() and value != slider.value():
                slider.setValue(value)
        clock = _clock(shown)
        if clock != getattr(self, "_last_elapsed", None):
            self._last_elapsed = clock
            self.elapsed.setText(clock)

    def _refresh_osd(self):
        if self.ctl is not None and not getattr(self, "_osd_cleared", False):
            try:
                self.ctl.command("osd-overlay", 1, "none", "", 1, 1, 0)
            except Exception:
                pass
            self._osd_cleared = True
        now = time.monotonic()
        kept = []
        for item in self._osd:
            if not isinstance(item, dict):
                item = {"born": item[0], "spans": item[1], "leave": item[2] if len(item) > 2 else None}
            stamp = item.get("fresh", item["born"])
            if item.get("leave") is None and now - stamp >= CHAT_LIFE:
                item["leave"] = now
            if item.get("leave") is not None and now - item["leave"] >= SLIDE:
                continue
            kept.append(item)
        self._osd = kept
        appearance = self.app.store.data["appearance"]
        theme = _shown_theme(appearance.get("theme"))
        osd = _dev_values(appearance, self._dev)["osd"]
        self.board.force = osd
        point = max(1, min(96, int(osd["size"])))
        self.board.bar_h = self._bar_height() + (FLOAT_GAP if self._is_modern() else 0)
        page = _palette(theme, appearance.get("accentColor"))
        page["border"] = self._face_paint(theme).get("border", page["border"])
        self.board.repeat = self._repeat
        ink = _dev_ink(osd, theme) if osd else ""
        if ink:
            page = dict(page)
            page["fg"] = ink
        other = str(appearance.get("accentColor2") or "#1F6A8A")
        if len(other) != 7 or not other.startswith("#"):
            other = "#1F6A8A"
        me = self._me()
        people = []
        for person in self._users:
            if person["ready"] and now >= self._ready_until.get(person["name"], 0):
                continue
            people.append(person)
        differ, missing = room_file_notes(self._users)
        notices = []
        if self._connected and now < self._alone_until:
            notices.append(tr(110))
        if differ:
            notices.append(tr(11))
        notices.extend(trf(58, name) for name in missing)
        self.board.show_state(point, page, me, page["accent"], other, notices, people, self._osd)

    def accept_files(self, paths, token=""):
        self._add_dropped(list(paths))
        if token:
            os.environ["XDG_ACTIVATION_TOKEN"] = token
        self.show()
        self.raise_()
        self.activateWindow()
        if token:
            os.environ.pop("XDG_ACTIVATION_TOKEN", None)

    def _notify_background(self, summary, body):
        if self.isActiveWindow():
            return
        self._notes.show(summary, body)

    def changeEvent(self, event):
        super().changeEvent(event)
        if event.type() == QEvent.Type.WindowStateChange and self.isMinimized():
            self._pip_restore_state = event.oldState() & ~Qt.WindowState.WindowMinimized
            if not self._pip and not self._pip_pending and self._current_path:
                self._pip_pending = True
                QTimer.singleShot(0, self._minimized_pip)

    def _minimized_pip(self):
        self._pip_pending = False
        if self.isMinimized() and not self._pip:
            self._enter_pip()

    def _enter_pip(self):
        if self._pip or not self._current_path:
            return
        if not self.isMinimized():
            self._pip_restore_state = self.windowState()
        self._pip = True
        self._close_popups(None)
        self.video.hide()
        self.stage.layout().removeWidget(self.video)
        self.video.setParent(self._pip_window)
        self._pip_window.layout().addWidget(self.video)
        self.video.notes = None
        self._pip_placeholder.show()
        screen = self.screen() or QGuiApplication.primaryScreen()
        area = screen.availableGeometry() if screen is not None else QRect(0, 0, 1280, 720)
        self._pip_window.resize(480, 270)
        self._pip_window.move(area.right() - 480 - 24, area.bottom() - 270 - 24)
        self._pip_window.show()
        self.video.show()
        self.video.redraw()
        self.video.setFocus()
        self._pip_window.reveal_controls()

    def _leave_pip(self):
        if not self._pip:
            return
        self._pip = False
        self.video.hide()
        self._pip_window.layout().removeWidget(self.video)
        self.video.setParent(self.stage)
        self.stage.layout().insertWidget(0, self.video, 1)
        self.video.notes = self.board.paint_on
        self._pip_window.hide()
        self._pip_placeholder.hide()
        self.video.show()
        self.stage.layout().activate()
        if self.isMinimized():
            self.setWindowState(self._pip_restore_state)
        self.show()
        self.raise_()
        self.activateWindow()
        self._last_move = time.monotonic()
        self._set_bar(True)
        self._place_overlays()
        self.video.redraw()
        self.centralWidget().update()
        self.bar.update()
        self.panel.update()
        self.video.setFocus()

    def closeEvent(self, event):
        self._pip_window.hide()
        self._ui_timer.stop()
        self._knob_timer.stop()
        self._awake.close()
        self.video.shutdown()
        event.accept()
        QApplication.instance().quit()
