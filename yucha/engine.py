# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
"""mpv's engine inside the yucha window. It does not open a window of its own.
Frames are drawn into this widget the same way mpv's own OpenGL example draws
them: into the widget's framebuffer."""

import json
import os
import re
import sys
import threading
import time
from pathlib import Path

from PySide6.QtCore import QByteArray, Qt, QUrl, Signal
from PySide6.QtGui import QOpenGLFunctions, QPainter
from PySide6.QtOpenGLWidgets import QOpenGLWidget
from PySide6.QtWidgets import QSizePolicy

from yucha.diagnostics import diag, sanitize_text, sanitize_url
from yucha.i18n import tr_error
from yucha.system import FILE_TRANSFER_MIME, portal_drop_files
from yucha.youtube import playback_options, youtube_format

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "third_party" / "syncplay" / "syncplay" / "resources" / "syncplayintf.lua"
STREAM_SCRIPT = Path(__file__).resolve().parent / "yucha_stream.lua"
_MISSING = object()
_OBSERVED_PROPS = (
    "pause", "speed", "duration", "time-pos", "eof-reached", "path",
    "track-list", "chapter-list", "video-params/h", "media-title",
    "demuxer-cache-state", "volume", "volume-max", "mute",
    "paused-for-cache", "cache-buffering-state", "hwdec-current",
)
# Syncplay reads this line from mpv to learn the filename and duration.
PLAYING_MSG = (
    "<SyncplayUpdateFile>\n"
    "ANS_filename=${filename}\n"
    "ANS_length=${=duration:${=length:0}}\n"
    "ANS_path=${path}\n"
    "</SyncplayUpdateFile>"
)
GL_COLOR_BUFFER_BIT = 0x00004000


def _player_log(level, prefix, text):
    clean = sanitize_text(text)
    diag.log("mpv", f"[{level}] {prefix}: {clean}")
    if not diag.is_enabled():
        print("libmpv [{}] {}: {}".format(level, prefix, clean), file=sys.stderr)


def _library_version(player):
    raw = None
    try:
        raw = player.mpv_version
    except Exception:
        raw = None
    found = re.search(r"(\d+)\.(\d+)", str(raw or ""))
    if not found:
        return None
    return int(found.group(1)), int(found.group(2))


def _hardware_decoding(vendor, renderer):
    name = (str(vendor or "") + " " + str(renderer or "")).casefold()
    if any(word in name for word in ("llvmpipe", "softpipe", "swrast", "swiftshader", "software")):
        return "no", "no"
    if "nvidia" in name:
        return "nvdec,nvdec-copy", "cuda"
    if re.search(r"\b(amd|ati|radeon|intel)\b", name):
        return "vaapi,vaapi-copy", "vaapi"
    return "auto-safe", "auto"


def _import_mpv():
    import ctypes.util

    forced = os.environ.get("YUCHA_LIBMPV")
    if forced:
        real = ctypes.util.find_library

        def find_library(name):
            if name == "mpv":
                return forced
            return real(name)

        ctypes.util.find_library = find_library
    import mpv
    return mpv


def _set_user_data(player, key, value):
    player.command("set", key, str(value))


def _del_user_data(player, key):
    try:
        player.command("del", key)
    except Exception:
        pass


class Picture(QOpenGLWidget):
    """The video area. Right click and Space pause. The wheel changes volume."""

    fullscreenRequested = Signal()
    volumeChanged = Signal(int)
    arrowPressed = Signal(int)
    filesDropped = Signal(list)
    enterPressed = Signal()
    youtubeAuthRequired = Signal()
    youtubeLoadFailed = Signal(str)

    def __init__(self, runtime, proxy_port=0, resolver=None, parent=None):
        super().__init__(parent)
        self.setUpdateBehavior(QOpenGLWidget.UpdateBehavior.PartialUpdate)
        self.setAttribute(Qt.WidgetAttribute.WA_OpaquePaintEvent, True)
        self.setAttribute(Qt.WidgetAttribute.WA_NoSystemBackground, True)
        self.setFocusPolicy(Qt.FocusPolicy.ClickFocus)
        self.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Expanding)
        self.setAcceptDrops(True)
        self.error = None
        self.ctx = None
        self._gl = None
        self.notes = None
        self._present = False
        self.mpv = None
        self._mpv_mod = None
        self._proxy_port = int(proxy_port or 0)
        self._resolver = resolver
        self._state = {}
        self._state_lock = threading.Lock()
        self.youtube_auth_failed = False
        self.youtube_load_failed = False
        self.ipc_path = Path(runtime) / "mpv.sock"
        try:
            if self.ipc_path.exists():
                self.ipc_path.unlink()
        except OSError:
            pass
        self._start_engine()

    def _on_log(self, level, prefix, text):
        _player_log(level, prefix, text)
        if prefix != "ytdl_hook":
            return
        lower = text.casefold()
        if "sign in to confirm" in lower and "not a bot" in lower:
            if not self.youtube_auth_failed:
                self.youtube_auth_failed = True
                self.youtubeAuthRequired.emit()
            return
        signal = getattr(self, "youtubeLoadFailed", None)
        if signal is not None and level in ("error", "fatal") and not self.youtube_auth_failed and not getattr(self, "youtube_load_failed", False):
            detail = " ".join(str(text or "").split())
            detail = re.sub(r"^ERROR:\s*(?:\[[^\]]+\]\s*[^:]+:\s*)?", "", detail)
            if detail:
                self.youtube_load_failed = True
                signal.emit(detail[:240])

    def _start_engine(self):
        self.youtube_auth_failed = False
        self.youtube_load_failed = False
        mpv = _import_mpv()
        self._mpv_mod = mpv
        proxy_port = getattr(self, "_proxy_port", 0)
        script_opts = "ytdl_hook-all_formats=yes"
        if proxy_port:
            script_opts = f"{script_opts},yucha_stream-port={proxy_port}"
        self.mpv = mpv.MPV(
            log_handler=self._on_log,
            loglevel="v" if diag.is_enabled() else "warn",
            vo="libmpv",
            idle="yes",
            force_window="no",
            keep_open="yes",
            keep_open_pause="yes",
            hr_seek="default",
            prefetch_playlist="yes",
            osc="no",
            config="no",
            cache="auto",
            demuxer_max_bytes="256MiB",
            demuxer_max_back_bytes="64MiB",
            demuxer_readahead_secs=60,
            cache_pause_wait=0.5,
            stream_buffer_size="256KiB",
            network_timeout=15,
            ytdl="yes",
            # libmpv merges streams itself; yt-dlp otherwise prefers 360p without ffmpeg.
            ytdl_format=youtube_format(),
            script_opts=script_opts,
            input_terminal="no",
            terminal="no",
            hwdec="auto-safe",
            input_ipc_server=str(self.ipc_path),
            term_playing_msg=PLAYING_MSG,
        )
        @self.mpv.event_callback("start-file")
        def on_start(_event):
            self.youtube_auth_failed = False
            self.youtube_load_failed = False

        # Retry transient CDN denials and network/DPI drops cleanly.
        self.mpv.stream_lavf_o = {
            "reconnect": "1",
            "reconnect_streamed": "1",
            "reconnect_on_network_error": "1",
            "reconnect_on_http_error": "403,429,500,502,503,504",
            "reconnect_delay_max": "1",
        }
        self.mpv.ytdl_raw_options = playback_options()
        found = _library_version(self.mpv)
        if found is None or (found[0] == 0 and found[1] < 23):
            raise RuntimeError("yucha needs libmpv 0.23 or newer")
        try:
            self.mpv.audio_client_name = "yucha"
        except Exception:
            pass
        if proxy_port:
            try:
                _set_user_data(self.mpv, "user-data/yucha/proxy-port", proxy_port)
            except Exception as exc:
                diag.log("engine", "set user-data proxy-port failed", err=exc)
        seq_box = {"latest": ""}

        def _on_need_resolve(_name, value):
            if not isinstance(value, str) or " " not in value:
                return
            seq, _, target_url = value.partition(" ")
            target_url = target_url.strip()
            if not target_url.startswith(("http://", "https://")):
                return
            seq_box["latest"] = seq
            resolver = getattr(self, "_resolver", None)
            player = getattr(self, "mpv", None)
            if player is None:
                return
            if resolver is None:
                _del_user_data(player, "user-data/yucha/resolved")
                try:
                    player.command("script-message-to", "yucha_stream", "yucha-resolved", seq)
                except Exception:
                    pass
                return
            diag.log("engine", "need-resolve", seq=seq, url=sanitize_url(target_url))

            def _worker():
                payload = None
                try:
                    payload = resolver.resolve_payload(target_url)
                except Exception as exc:
                    diag.log("engine", "need-resolve failed", seq=seq, err=exc)
                if getattr(self, "mpv", None) is not player:
                    return
                if seq_box["latest"] == seq:
                    try:
                        if payload:
                            if hasattr(resolver, "activate"):
                                resolver.activate(payload)
                            _set_user_data(player, "user-data/yucha/resolved", json.dumps(payload, ensure_ascii=False))
                        else:
                            _del_user_data(player, "user-data/yucha/resolved")
                    except Exception as exc:
                        diag.log("engine", "set resolved failed", seq=seq, err=exc)
                try:
                    player.command("script-message-to", "yucha_stream", "yucha-resolved", seq)
                    diag.log("engine", "resolved notified", seq=seq, hit=bool(payload))
                except Exception as exc:
                    diag.log("engine", "script-message failed", seq=seq, err=exc)

            threading.Thread(target=_worker, daemon=True).start()

        stream_loaded = False
        hook_ready = threading.Event()
        if STREAM_SCRIPT.is_file():
            self.mpv.observe_property("user-data/yucha/need-resolve", _on_need_resolve)
            self.mpv.observe_property("user-data/yucha/hook-ready", lambda _n, v: hook_ready.set() if v else None)
            self.mpv.command("load-script", str(STREAM_SCRIPT))
            stream_loaded = True
        # "script" is only a command-line alias. libmpv does not accept it
        # as an option, and the player quit before the window opened.
        self.mpv.command("load-script", str(SCRIPT))
        if hasattr(self, "_state_lock"):
            self._observe_properties()
        for _ in range(50):
            if self.ipc_path.exists() and (not stream_loaded or hook_ready.is_set()):
                if stream_loaded:
                    diag.log("engine", "yucha_stream hook ready")
                return
            time.sleep(0.02)
        if not self.ipc_path.exists():
            raise RuntimeError("mpv did not open its control socket")
        diag.log("engine", "yucha_stream hook did not signal ready within 1s")

    def _addr(self, _ctx, name):
        gl = self.context()
        if gl is None or not name:
            return None
        if not isinstance(name, (bytes, bytearray)):
            name = str(name).encode()
        ptr = gl.getProcAddress(QByteArray(name))
        if not ptr:
            return None
        value = int(ptr)
        return value or None

    def initializeGL(self):
        mpv = self._mpv_mod
        self._proc_cb = mpv.MpvGlGetProcAddressFn(self._addr)
        gl = QOpenGLFunctions()
        gl.initializeOpenGLFunctions()
        self._gl = gl
        try:
            if sys.platform.startswith("linux") and _library_version(self.mpv) >= (0, 40):
                # libmpv's auto interop loads every vendor's driver before decoding.
                hwdec, interop = _hardware_decoding(gl.glGetString(0x1F00), gl.glGetString(0x1F01))
                self.mpv.hwdec = hwdec
                self.mpv.gpu_hwdec_interop = interop
            self.ctx = mpv.MpvRenderContext(
                self.mpv,
                "opengl",
                opengl_init_params={"get_proc_address": self._proc_cb},
            )
        except Exception as exc:
            self.error = tr_error(47, exc)
            self.ctx = None
            return
        self.ctx.update_cb = self.update

    def update(self, *args):
        # Only mpv's own callback asks to count this paint as a presented frame.
        self._present = True
        super().update(*args)

    def redraw(self):
        QOpenGLWidget.update(self)

    def paintGL(self):
        # The notices are painted into this same framebuffer. A separate widget
        # above the video only moved on the video's own frames while it played.
        present = self._present
        self._present = False
        painter = QPainter(self)
        try:
            painter.beginNativePainting()
            try:
                self._draw_video(present)
            finally:
                painter.endNativePainting()
            if self.notes is not None:
                self.notes(painter, max(1, self.width()), max(1, self.height()))
        finally:
            painter.end()

    def _draw_video(self, present):
        gl = getattr(self, "_gl", None)
        if gl is None:
            gl = QOpenGLFunctions()
            gl.initializeOpenGLFunctions()
            self._gl = gl
        gl.glClearColor(0.0, 0.0, 0.0, 1.0)
        gl.glClear(GL_COLOR_BUFFER_BIT)
        if self.ctx is None:
            return
        ratio = self.devicePixelRatioF()
        width = max(1, int(round(self.width() * ratio)))
        height = max(1, int(round(self.height() * ratio)))
        try:
            self.ctx.render(
                flip_y=True,
                opengl_fbo={
                    "fbo": int(self.defaultFramebufferObject()),
                    "w": width,
                    "h": height,
                    "internal_format": 0,
                },
            )
            if present:
                self.ctx.report_swap()
        except Exception as exc:
            self.error = tr_error(48, exc)
            self.ctx = None

    def mousePressEvent(self, event):
        self.setFocus(Qt.FocusReason.MouseFocusReason)
        if event.button() == Qt.MouseButton.RightButton:
            self._pause()
            event.accept()
            return
        super().mousePressEvent(event)

    def keyPressEvent(self, event):
        key = event.key()
        if key == Qt.Key.Key_Space and not event.isAutoRepeat():
            self._pause()
            event.accept()
            return
        if key in (Qt.Key.Key_Return, Qt.Key.Key_Enter) and not event.isAutoRepeat():
            self.enterPressed.emit()
            event.accept()
            return
        if key in (Qt.Key.Key_Left, Qt.Key.Key_Right, Qt.Key.Key_Up, Qt.Key.Key_Down):
            self.arrowPressed.emit(int(key))
            event.accept()
            return
        super().keyPressEvent(event)

    def mouseDoubleClickEvent(self, event):
        if event.button() == Qt.MouseButton.LeftButton:
            self.fullscreenRequested.emit()
            event.accept()
            return
        super().mouseDoubleClickEvent(event)

    def wheelEvent(self, event):
        steps = event.angleDelta().y() / 120.0
        if steps and self.mpv is not None:
            try:
                hit, cur = self.cached("volume") if hasattr(self, "cached") else (False, None)
                self.mpv.command("add", "volume", 5 * steps)
                if hit and cur is not None:
                    cap_hit, cap_val = self.cached("volume-max")
                    ceiling = float(cap_val) if cap_hit and cap_val else 200.0
                    level = max(0, min(int(round(ceiling)), int(round(float(cur) + 5 * steps))))
                else:
                    level = int(round(float(self.mpv.volume)))
            except Exception:
                level = None
            if level is not None:
                self.volumeChanged.emit(level)
        event.accept()

    def dragEnterEvent(self, event):
        mime = event.mimeData()
        if mime.hasFormat(FILE_TRANSFER_MIME) or mime.hasUrls():
            event.acceptProposedAction()
        else:
            event.ignore()

    def dropEvent(self, event):
        mime = event.mimeData()
        portal = mime.hasFormat(FILE_TRANSFER_MIME)
        if not portal and not mime.hasUrls():
            event.ignore()
            return
        files = portal_drop_files(mime.data(FILE_TRANSFER_MIME)) if portal else []
        if portal and not files:
            print(tr_error(171), file=sys.stderr)
        urls = [QUrl.fromLocalFile(path) for path in files] if files else mime.urls()
        paths = []
        for url in urls:
            if url.isLocalFile():
                path = Path(url.toLocalFile())
                if path.is_absolute() and path.name not in {"", ".."}:
                    paths.append(str(path))
            elif url.isValid() and url.scheme() in {"http", "https"} and url.host():
                paths.append(url.toString())
        event.acceptProposedAction()
        self.filesDropped.emit(paths)

    def _pause(self):
        if self.mpv is None:
            return
        try:
            self.mpv.command("cycle", "pause")
        except Exception:
            pass

    def _observe_properties(self):
        player = self.mpv
        if player is None:
            return
        for prop in _OBSERVED_PROPS:
            def _on_prop(name, value):
                with self._state_lock:
                    prev = self._state.get(name, _MISSING)
                    self._state[name] = value
                if name == "paused-for-cache" and value is not prev:
                    _, cstate = self.cached("demuxer-cache-state")
                    cdur = cstate.get("cache-duration") if isinstance(cstate, dict) else None
                    rate = cstate.get("raw-input-rate") if isinstance(cstate, dict) else None
                    diag.log("cache", "paused-for-cache changed", active=bool(value), cache_sec=cdur, rate=rate)

            try:
                player.observe_property(prop, _on_prop)
            except Exception:
                pass

    def set_debug_mode(self, enabled):
        if self.mpv is None:
            return
        level = "v" if enabled else "warn"
        try:
            if hasattr(self.mpv, "set_loglevel"):
                self.mpv.set_loglevel(level)
            else:
                self.mpv.loglevel = level
        except Exception as exc:
            diag.log("engine", "set_debug_mode failed", err=exc)

    def cached(self, name):
        with self._state_lock:
            val = self._state.get(name, _MISSING)
        if val is _MISSING:
            return False, None
        return True, val

    def set_resolver(self, resolver):
        self._resolver = resolver

    def set_resolved(self, payload_json):
        if self.mpv is None:
            return
        try:
            if payload_json:
                _set_user_data(self.mpv, "user-data/yucha/resolved", str(payload_json))
            else:
                _del_user_data(self.mpv, "user-data/yucha/resolved")
        except Exception as exc:
            if payload_json:
                diag.log("engine", "set_resolved failed", err=exc)

    def set_proxy_port(self, port):
        self._proxy_port = int(port or 0)
        if self.mpv is None:
            return
        try:
            self.mpv.command("change-list", "script-opts", "append", f"yucha_stream-port={self._proxy_port}")
        except Exception:
            pass
        try:
            _set_user_data(self.mpv, "user-data/yucha/proxy-port", self._proxy_port)
        except Exception as exc:
            diag.log("engine", "set_proxy_port failed", err=exc)

    def shutdown(self):
        ctx, self.ctx = self.ctx, None
        player, self.mpv = self.mpv, None
        if ctx is not None:
            try:
                ctx.free()
            except Exception:
                pass
        if player is not None:
            try:
                player.terminate()
            except Exception:
                pass
