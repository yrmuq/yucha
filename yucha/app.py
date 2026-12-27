# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
"""Wire the saved config, the mpv window, and the Syncplay client."""

import os
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "third_party" / "syncplay"))

from twisted.internet import reactor

from yucha import APP_NAME, PROFILE
from yucha.bridge import Bridge
from yucha.configstore import ConfigStore, bounded_int, dev_settings, font_name, hex_color, port_number, runtime_dir, youtube_quality
from yucha.diagnostics import diag, sanitize_url
from yucha.i18n import languages, tr_error, use
from yucha.player_ui import PlayerUI
from yucha.proxy import ProxyManager
from yucha.session import launch_player, make_client, submit_login
from yucha.stream_proxy import StreamProxyServer
from yucha.youtube import YouTubeResolver, video_url


def _ensure_local_no_proxy():
    if not any(os.environ.get(k) for k in ("HTTP_PROXY", "http_proxy", "HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy")):
        return
    for key in ("NO_PROXY", "no_proxy"):
        cur = os.environ.get(key, "").strip()
        items = [x.strip() for x in cur.split(",") if x.strip()] if cur else []
        changed = False
        for host in ("127.0.0.1", "localhost", "::1"):
            if host not in items:
                items.append(host)
                changed = True
        if changed or not cur:
            os.environ[key] = ",".join(items)


class App(object):
    def __init__(self):
        _ensure_local_no_proxy()
        self.store = ConfigStore()
        use(self.store.data["appearance"].get("language"))
        self.runtime = runtime_dir()
        self.bridge = Bridge(self.runtime)
        self.ui = PlayerUI(self.bridge)
        self.client = make_client(self.ui, self.store)
        self.ui.addClient(self.client)
        self.proxy = ProxyManager(on_change=self._on_proxy_status)
        self.stream_proxy = StreamProxyServer(proxy_getter=self.proxy.effective_url)
        self.resolver = YouTubeResolver(
            register_stream_fn=self.stream_proxy.register,
            proxy_getter=self.proxy.effective_url,
            on_error=self._on_youtube_error,
            prewarm_fn=self.stream_proxy.prewarm_urls,
            activate_fn=self.stream_proxy.activate,
        )
        self.resolver.set_quality(self.store.data["appearance"].get("youtubeQuality"))
        self.stream_proxy.set_resolver(self.resolver)
        self.stream_proxy.start()
        self.proxy.start_if_enabled()
        self.client._proxy_spec = self.proxy.syncplay_proxy()
        diag.set_enabled(bool(self.store.data["appearance"].get("debugMode")), app=self)

    def _on_proxy_status(self, state, text):
        self.client._proxy_spec = self.proxy.syncplay_proxy()
        self.bridge.emit({"e": "proxy", "state": state, "text": text})

    def _on_youtube_error(self, url, detail, auth_required):
        diag.log("ytdl", "youtube error", url=sanitize_url(url), auth=auth_required, detail=detail)
        self.bridge.emit({
            "e": "youtube-error",
            "url": url,
            "detail": detail,
            "auth": bool(auth_required),
        })

    def shutdown(self):
        self.resolver.shutdown()
        self.stream_proxy.stop()
        self.proxy.stop()

    def boot(self):
        if self.store.has_connection():
            reactor.callWhenRunning(lambda: self._connect_saved())

    def _connect_saved(self):
        conn = self.store.data["connection"]
        self._connect(
            str(conn.get("host") or ""),
            conn.get("port") or 8999,
            str(conn.get("name") or ""),
            str(conn.get("room") or ""),
            str(conn.get("password") or ""),
        )

    def _connect(self, host, port, name, room, password):
        host = host.strip()
        name = name.strip()
        room = room.strip()
        try:
            port = int(port)
        except (TypeError, ValueError):
            port = 0
        if not host or not name or not room or not (1 <= port <= 65535):
            self.bridge.emit({
                "e": "conn",
                "state": "failed",
                "text": tr_error(46),
                "openPanel": True,
            })
            return
        submit_login(self.client, host, port, name, room, password)

    def on_command(self, command):
        kind = command.get("c")
        if kind == "connect":
            host = str(command.get("host") or "").strip()
            name = str(command.get("name") or "").strip()
            room = str(command.get("room") or "").strip()
            password = str(command.get("password") or "")
            raw_port = command.get("port")
            if raw_port is None or str(raw_port).strip() == "":
                port = 8999
            else:
                port = port_number(raw_port)
            if port is None or not host or not name or not room:
                self.bridge.emit({
                    "e": "conn",
                    "state": "failed",
                    "text": tr_error(46),
                    "openPanel": True,
                })
                return
            self.store.data["connection"].update({
                "host": host,
                "port": port,
                "name": name,
                "password": password,
                "room": room,
            })
            self.store.save()
            reactor.callFromThread(self._connect, host, port, name, room, password)
        elif kind == "chat":
            text = str(command.get("text") or "").strip()
            if text and self.client._running:
                reactor.callFromThread(self.client.sendChat, text)
        elif kind == "share-youtube":
            url = video_url(command.get("url"))

            def share():
                try:
                    sent = self.client.share_youtube(url)
                except Exception:
                    sent = False
                self.bridge.emit({"e": "share-result", "url": url, "sent": sent})

            if url:
                reactor.callFromThread(share)
        elif kind == "appearance":
            appearance = self.store.data["appearance"]
            theme = command.get("theme")
            if theme in ("dark", "light", "auto"):
                appearance["theme"] = theme
            color = hex_color(command.get("chatColor"), appearance.get("chatColor") or "#F4F1EA")
            appearance["chatColor"] = color
            accent = hex_color(command.get("accentColor"), appearance.get("accentColor") or "#9A3A52")
            appearance["accentColor"] = accent
            second = hex_color(command.get("accentColor2"), appearance.get("accentColor2") or "#1F6A8A")
            appearance["accentColor2"] = second
            appearance["chatFontSize"] = bounded_int(
                command.get("chatFontSize"), appearance.get("chatFontSize") or 17, 14, 20
            )
            appearance["checkUpdates"] = bool(command.get("checkUpdates", appearance.get("checkUpdates", True)))
            if command.get("uiFontSize") is not None:
                appearance["uiFontSize"] = bounded_int(command.get("uiFontSize"), 13, 10, 16)
            appearance["autoplayNext"] = bool(command.get("autoplayNext", appearance.get("autoplayNext", False)))
            appearance["fastforwardOnDesync"] = bool(
                command.get("fastforwardOnDesync", appearance.get("fastforwardOnDesync", True))
            )
            appearance["slowOnDesync"] = bool(command.get("slowOnDesync", appearance.get("slowOnDesync", True)))
            try:
                ceiling = int(command.get("volumeMax", appearance.get("volumeMax", 100)))
            except (TypeError, ValueError):
                ceiling = 100
            appearance["volumeMax"] = max(100, min(200, ceiling))
            overlay = command.get("volumeOverlay") or appearance.get("volumeOverlay") or "horizontal"
            appearance["volumeOverlay"] = "vertical" if overlay == "vertical" else "horizontal"
            side = command.get("mainPanel", appearance.get("mainPanel", "right"))
            appearance["mainPanel"] = "left" if side == "left" else "right"
            language = command.get("language", appearance.get("language") or "English")
            language = str(language or "English")
            if language != "System" and language not in languages():
                language = "English"
            appearance["language"] = language
            appearance["youtubeQuality"] = youtube_quality(command.get("youtubeQuality", appearance.get("youtubeQuality")))
            appearance["subFont"] = font_name(command.get("subFont", appearance.get("subFont")))
            appearance["subFontSize"] = bounded_int(
                command.get("subFontSize"), appearance.get("subFontSize") or 55, 52, 58
            )
            appearance["subColor"] = hex_color(command.get("subColor"), appearance.get("subColor") or "#FFFFFF")
            style = command.get("style") or appearance.get("style") or "modern"
            appearance["style"] = "classic" if style == "classic" else "modern"
            if "dev" in command:
                appearance["dev"] = dev_settings(command["dev"])
            if "devTab" in command:
                appearance["devTab"] = bool(command["devTab"])
            if "debugMode" in command:
                appearance["debugMode"] = bool(command["debugMode"])
                diag.set_enabled(appearance["debugMode"], app=self)
            if "panelWidth" in command:
                appearance["panelWidth"] = bounded_int(command["panelWidth"], 380, 240, 900)
            use(language)
            self.client._config["pauseOnLeave"] = True
            self.client._config["fastforwardOnDesync"] = appearance["fastforwardOnDesync"]
            self.client._config["slowOnDesync"] = appearance["slowOnDesync"]
            resolver = getattr(self, "resolver", None)
            if resolver is not None:
                resolver.set_quality(appearance["youtubeQuality"])
            self.store.save()
        elif kind == "proxy":
            previous_sync = self.proxy.syncplay_proxy()
            self.proxy.apply(command.get("settings") or {})
            self.resolver.invalidate()
            new_sync = self.proxy.syncplay_proxy()
            self.client._proxy_spec = new_sync
            if new_sync != previous_sync and self.client._running and self.store.has_connection():
                reactor.callFromThread(self._reconnect_for_proxy)

    def _reconnect_for_proxy(self):
        if self.client._running:
            self.client.stop(True)
        self._connect_saved()

def main():
    from pathlib import Path

    # Bundled Qt cannot use the host's theme plugins; its portal opens the host chooser.
    if sys.platform.startswith("linux"):
        os.environ["QT_QPA_PLATFORMTHEME"] = "xdgdesktopportal"

    from PySide6.QtCore import Qt, QTimer
    from PySide6.QtGui import QGuiApplication, QIcon
    from PySide6.QtWidgets import QApplication

    # The desktop scale is the only scale. Fontconfig's own DPI was a second
    # one, so the same point size grew again on a 2K screen.
    os.environ["QT_FONT_DPI"] = "96"
    QGuiApplication.setHighDpiScaleFactorRoundingPolicy(
        Qt.HighDpiScaleFactorRoundingPolicy.PassThrough
    )

    from yucha.configstore import runtime_dir
    from yucha.system import FileBridge, handoff, media_paths
    from yucha.window import MainWindow

    paths = media_paths(sys.argv[1:])
    sock = runtime_dir() / "open.sock"
    token = os.environ.get("XDG_ACTIVATION_TOKEN") or ""
    if sock.exists() and handoff(paths, sock, token):
        return

    # Qt may contact the portal during construction; register the desktop ID first.
    QApplication.setApplicationName(APP_NAME)
    QGuiApplication.setDesktopFileName(os.environ.get("FLATPAK_ID") or PROFILE)
    # Keep libmpv's rendering context when moving the video between windows.
    QApplication.setAttribute(Qt.ApplicationAttribute.AA_ShareOpenGLContexts)
    qt = QApplication([])
    bridge = FileBridge(sock)
    if not bridge.reserve():
        # The owner may still be starting Qt and libmpv.
        for _ in range(100):
            if sock.exists() and handoff(paths, sock, token):
                return
            time.sleep(0.05)
        raise SystemExit(tr_error(205))
    icon = Path(__file__).resolve().parent / "icon.png"
    if icon.is_file():
        qt.setWindowIcon(QIcon(str(icon)))
    # Twisted only finishes name lookup after its startup. iterate() alone
    # never runs that, so a room connect would stay on "Connecting...".
    reactor.startRunning(installSignalHandlers=False)
    app = App()
    window = MainWindow(app)
    window.show()
    bridge.opened.connect(window.accept_files)
    if not bridge.start():
        raise SystemExit(tr_error(205))
    qt.processEvents()
    player = launch_player(app.client, app.runtime, window.video.ipc_path)
    window.set_player(player)
    if paths:
        window.accept_files(paths, "")
    reactor.addSystemEventTrigger("before", "shutdown", app.client.stop, True)

    def tick():
        try:
            reactor.iterate(0)
        except Exception as exc:
            if not getattr(tick, "reported", False):
                tick.reported = True
                print(tr_error(166, exc), file=sys.stderr)

    timer = QTimer()
    timer.timeout.connect(tick)
    timer.start(10)
    try:
        app.boot()
        qt.exec()
    finally:
        timer.stop()
        bridge.stop()
        if hasattr(app, "shutdown"):
            app.shutdown()
        if reactor.running:
            reactor.stop()
            # Process shutdown after Qt's timer stops so Twisted joins its DNS workers.
            reactor.iterate(0)
