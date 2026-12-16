# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
"""In-memory and stderr diagnostic telemetry for troubleshooting playback and network stalls."""

import datetime as _dt
import os
import platform
import re
import shutil
import tempfile
import sys
import threading
import time
from collections import deque
from pathlib import Path
from urllib.parse import urlsplit


MAX_LOG_LINES = 4000


def sanitize_url(url):
    """Keep only the network origin. Local filenames and signed paths are private."""
    raw = str(url or "").strip()
    if not raw:
        return ""
    if "://" not in raw:
        return "<local>"
    try:
        parts = urlsplit(raw)
        host = parts.hostname
        port = parts.port
    except ValueError:
        return "<invalid-url>"
    if not host or parts.scheme not in ("http", "https", "socks5", "socks5h", "socks"):
        return "<private>"
    if ":" in host:
        host = f"[{host}]"
    return f"{parts.scheme}://{host}" + (f":{port}" if port else "")


_PRIVATE = re.compile(
    r"(?i)(?:cookie|authorization|password|passwd|secret|bearer|token|signature|api[_-]?key|"
    r"\bsig\s*=|ANS_(?:filename|path)|\b(?:filename|path|proxy|headers?)\s*[:=]|"
    r"[?&][^\s=]+=[^\s]+|[^\s]+:[^\s]+@|[/\\])"
)


def sanitize_text(value):
    """External tools can embed entire HTTP headers, EDLs or paths in a line."""
    text = " ".join(str(value if value is not None else "").split())
    if _PRIVATE.search(text):
        cause = re.match(r"(?:Cannot|Failed to) open\b", text)
        return (cause[0] + " " if cause else "") + "<redacted>"
    return text[:500]


def _format_fields(fields):
    parts = []
    for key, value in fields.items():
        if value is None or value == "":
            continue
        if key in ("url", "via", "proxy", "path") or (key == "host" and "://" in str(value)):
            text = sanitize_url(value)
        elif _PRIVATE.search(key + "=") and not isinstance(value, bool):
            text = "<redacted>"
        else:
            text = sanitize_text(value)
        if len(text) > 300:
            text = text[:297] + "..."
        parts.append(f"{key}={text}")
    return (" " + " ".join(parts)) if parts else ""


class DebugLog(object):
    """Thread-safe ring buffer + optional stderr logger controlled by debugMode."""

    def __init__(self, capacity=MAX_LOG_LINES):
        self._lock = threading.Lock()
        self._enabled = False
        self._started = time.monotonic()
        self._lines = deque(maxlen=capacity)

    def is_enabled(self):
        with self._lock:
            return self._enabled

    def set_enabled(self, enabled, app=None, window=None):
        flag = bool(enabled)
        changed = False
        with self._lock:
            if flag != self._enabled:
                self._enabled = flag
                self._lines.clear()
                self._started = time.monotonic()
                changed = True
        if changed and flag:
            self.log("diag", "debug mode enabled")
            for line in self.environment_lines(app=app, window=window):
                self.log("env", line)
        return flag

    def log(self, area, message, force_buffer=False, **fields):
        with self._lock:
            enabled = self._enabled
            if not enabled and not force_buffer:
                return
            now = _dt.datetime.now().strftime("%Y-%m-%d %H:%M:%S.%f")[:-3]
            elapsed = time.monotonic() - self._started
            text = sanitize_text(message)
            line = f"[{now} +{elapsed:8.3f}s] [{area}] {text}{_format_fields(fields)}"
            self._lines.append(line)
        if enabled:
            try:
                print(line, file=sys.stderr, flush=True)
            except Exception:
                pass

    def environment_lines(self, app=None, window=None):
        lines = []
        try:
            from yucha import __version__
        except Exception:
            __version__ = "?"
        lines.append(f"yucha={__version__} python={platform.python_version()} os={platform.platform()} arch={platform.machine()}")
        tools = {name: bool(shutil.which(name)) for name in ("node", "curl", "wget", "mpv", "xray", "sing-box")}
        lines.append("tools=" + ",".join(f"{k}:{'yes' if v else 'no'}" for k, v in tools.items()))
        env_proxies = []
        for key in ("ALL_PROXY", "all_proxy", "HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "NO_PROXY", "no_proxy"):
            val = os.environ.get(key)
            if val:
                shown = "configured" if "no_proxy" in key.lower() else sanitize_url(val)
                env_proxies.append(f"{key}={shown}")
        lines.append("env_proxy=" + (", ".join(env_proxies) if env_proxies else "none"))
        if os.environ.get("APPIMAGE"):
            lines.append("packaging=appimage")
        elif os.environ.get("FLATPAK_ID"):
            lines.append("packaging=flatpak")
        else:
            lines.append("packaging=source")

        try:
            from yucha.proxy import detect_system_proxy
            sys_proxy = detect_system_proxy()
            lines.append("detected_system_proxy=" + (sanitize_url(sys_proxy) or "none"))
        except Exception as exc:
            lines.append(f"detected_system_proxy=err:{type(exc).__name__}")

        if app is not None:
            store = getattr(app, "store", None)
            if store is not None:
                look = (store.data or {}).get("appearance") or {}
                lines.append(
                    f"appearance youtubeQuality={look.get('youtubeQuality')} "
                    f"fastforwardOnDesync={look.get('fastforwardOnDesync')} "
                    f"slowOnDesync={look.get('slowOnDesync')}"
                )
            proxy_mgr = getattr(app, "proxy", None)
            if proxy_mgr is not None:
                st, err, active = proxy_mgr.status()
                mode = (getattr(proxy_mgr, "settings", None) or {}).get("mode")
                route_sync = (getattr(proxy_mgr, "settings", None) or {}).get("routeSyncplay")
                lines.append(
                    f"yucha_proxy state={st} mode={mode} routeSyncplay={route_sync} "
                    f"active={sanitize_url(active) or 'none'} err={sanitize_text(err) or 'none'}"
                )
            client = getattr(app, "client", None)
            if client is not None:
                lines.append(
                    f"syncplay running={getattr(client, '_running', False)} "
                    f"via_proxy={bool(getattr(client, '_proxy_spec', None))}"
                )

        try:
            from yucha.youtube import cookie_file
            cpath = cookie_file()
            lines.append(f"youtube_cookies present={cpath.is_file()} size={cpath.stat().st_size if cpath.is_file() else 0}")
        except Exception:
            pass

        if window is not None:
            lines.extend(self._window_snapshot(window))
        if app is not None:
            sp = getattr(app, "stream_proxy", None)
            if sp is not None and hasattr(sp, "debug_snapshot"):
                lines.extend(sp.debug_snapshot())
        return lines

    def _window_snapshot(self, window):
        lines = []
        try:
            current = getattr(window, "_current_path", "")
            lines.append(
                f"player current={sanitize_url(current) or 'none'} "
                f"paused={getattr(window, '_paused', None)} "
                f"duration={getattr(window, '_duration', None)}"
            )
            video = getattr(window, "video", None)
            mpv_obj = getattr(video, "mpv", None) if video is not None else None
            props = (
                "mpv-version", "hwdec", "hwdec-current", "gpu-hwdec-interop",
                "cache", "demuxer-max-bytes", "demuxer-readahead-secs",
                "stream-buffer-size", "network-timeout", "ytdl-format",
                "paused-for-cache", "cache-speed", "cache-buffering-state",
                "demuxer-cache-duration", "video-format", "video-params",
                "audio-codec-name", "demuxer-cache-state",
            )
            for name in props:
                val = None
                if video is not None and hasattr(video, "cached"):
                    hit, cval = video.cached(name)
                    if hit:
                        val = cval
                if val is None and mpv_obj is not None:
                    try:
                        val = mpv_obj[name]
                    except Exception:
                        val = None
                if val is not None:
                    if name == "demuxer-cache-state" and isinstance(val, dict):
                        summary = {
                            k: val.get(k) for k in (
                                "cache-duration", "fw-bytes", "total-bytes",
                                "eof", "underrun", "raw-input-rate", "reader-pts",
                            ) if k in val
                        }
                        lines.append(f"mpv.{name}={summary}")
                    else:
                        lines.append(f"mpv.{name}={sanitize_text(val)}")
            if mpv_obj is not None:
                try:
                    tlist = mpv_obj["track-list"] or []
                    sel = [
                        {k: t.get(k) for k in ("id", "type", "codec", "demux-w", "demux-h", "demux-fps", "demux-bitrate", "lang") if t.get(k) is not None}
                        for t in tlist if isinstance(t, dict) and t.get("selected")
                    ]
                    lines.append(f"mpv.selected_tracks={sanitize_text(sel)} total_tracks={len(tlist)}")
                except Exception:
                    pass
        except Exception as exc:
            lines.append(f"window_snapshot_error={type(exc).__name__}")
        return lines

    def build_report(self, app=None, window=None):
        header = [
            "=== YUCHA DEBUG REPORT ===",
            f"exported_at={_dt.datetime.now().isoformat(timespec='seconds')}",
            "--- ENVIRONMENT & PLAYER SNAPSHOT ---",
        ]
        header.extend(self.environment_lines(app=app, window=window))
        header.append("--- EVENT LOG ---")
        with self._lock:
            events = list(self._lines)
        if not events:
            events = ["(no events recorded while debug mode was active)"]
        return "\n".join(header + events) + "\n"

    def export_to_dir(self, folder, app=None, window=None):
        directory = Path(folder)
        stamp = _dt.datetime.now().strftime("%Y%m%d-%H%M%S")
        report = self.build_report(app=app, window=window)
        with tempfile.NamedTemporaryFile(mode="w", dir=directory, encoding="utf-8",
                                         prefix=f"yucha-debug-{stamp}-", suffix=".txt", delete=False) as output:
            output.write(report)
        return Path(output.name)


diag = DebugLog()
