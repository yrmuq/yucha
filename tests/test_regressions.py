# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
"""Cross-component tests with local transports and no external network."""

import io
import os
import sys
import tempfile
import threading
import unittest
from contextlib import redirect_stderr
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

from PySide6.QtCore import Qt
from twisted.internet import defer, task
from twisted.internet.testing import StringTransport

from yucha.app import App, PlayerUI
from yucha import fetch_newer_stable, session
from yucha.bridge import Bridge
from yucha.configstore import ConfigStore
from yucha.diagnostics import DebugLog
from yucha.proxy import ProxyManager, normalize_proxy_settings, validate_proxy_settings
from yucha.stream_proxy import StreamProxyServer, _HttpPool
from yucha.system import FileBridge, handoff, media_paths
from yucha.youtube import YouTubeResolver, build_edl_payload


URL = "https://www.youtube.com/watch?v=jNQXAC9IVRw"


class Regressions(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        env = patch.dict(os.environ, XDG_CONFIG_HOME=tmp.name, XDG_DATA_HOME=tmp.name, YUCHA_MPV="mpv")
        env.start()
        self.addCleanup(env.stop)

    def test_room_playlist_reaches_real_ui_bridge_and_failed_share_is_reported(self):
        bridge = Mock()
        client = session.make_client(PlayerUI(bridge), ConfigStore())
        client.playlist.changePlaylist([URL], "friend")
        bridge.emit.assert_called_with({"e": "shared-youtube", "user": "friend", "url": URL})
        app = SimpleNamespace(client=client, bridge=bridge)
        with patch("yucha.app.reactor.callFromThread", side_effect=lambda fn: fn()):
            App.on_command(app, {"c": "share-youtube", "url": URL})
        bridge.emit.assert_called_with({"e": "share-result", "sent": False, "url": URL})

    def test_retries_survive_first_error_and_stop_at_limit(self):
        client = session.make_client(PlayerUI(Mock()), ConfigStore())
        clock = task.Clock()
        endpoint = Mock()
        endpoint.connect.side_effect = lambda factory: defer.fail(OSError("offline"))
        service = session.ClientService
        with patch.object(session, "reactor", clock), patch.object(session.constants, "RECONNECT_RETRIES", 2), \
                patch.object(session, "HostnameEndpoint", return_value=endpoint), \
                patch.object(session, "ClientService", side_effect=lambda *a, **kw: service(*a, clock=clock, **kw)):
            session.connect_network(client, "localhost", 8999)
            clock.advance(0.3)
            self.assertTrue(client._running)
            self.assertEqual(endpoint.connect.call_count, 2)
            clock.advance(1)
            self.assertFalse(client._running)
            self.assertEqual(endpoint.connect.call_count, 3)
            self.assertFalse(clock.getDelayedCalls())

    def tunnel(self, scheme):
        clock = task.Clock()
        wire = StringTransport()
        factory = Mock()

        def connect(tunnel_factory):
            proto = tunnel_factory.buildProtocol(None)
            wire.proxy = proto
            proto.makeConnection(wire)
            return defer.succeed(proto)

        with patch.object(session, "HostnameEndpoint") as endpoint:
            endpoint.return_value.connect.side_effect = connect
            tunnel = session.ProxyEndpoint(clock, scheme, "localhost", 9000, "room.example", 8999, "a", "b")
            result = tunnel.connect(factory)
        return clock, wire, factory, result

    def test_authenticated_socks_and_fragmented_reply(self):
        clock, wire, factory, result = self.tunnel("socks5")
        self.assertEqual(wire.value(), b"\x05\x01\x02")
        wire.clear()
        wire.proxy.dataReceived(b"\x05\x02")
        self.assertEqual(wire.value(), b"\x01\x01a\x01b")
        wire.clear()
        wire.proxy.dataReceived(b"\x01\x00")
        self.assertIn(b"room.example", wire.value())
        wire.proxy.dataReceived(b"\x05\x00\x00")
        self.assertFalse(result.called)
        wire.proxy.dataReceived(b"\x01" + bytes(6) + b"hello")
        factory.buildProtocol.return_value.dataReceived.assert_called_once_with(b"hello")
        self.assertTrue(result.called)
        self.assertFalse(clock.getDelayedCalls())

    def test_connect_auth_timeout_and_late_reply(self):
        clock, wire, factory, result = self.tunnel("http")
        self.assertIn(b"Proxy-Authorization: Basic YTpi\r\n", wire.value())
        failed = Mock(return_value=None)
        result.addErrback(failed)
        clock.advance(13)
        self.assertTrue(wire.disconnecting)
        self.assertTrue(failed.call_args.args[0].check(defer.TimeoutError))
        wire.proxy.dataReceived(b"HTTP/1.1 200 OK\r\n\r\n")
        factory.buildProtocol.assert_not_called()

    def test_disabled_failed_and_invalid_proxies(self):
        manager = ProxyManager()
        manager.settings = normalize_proxy_settings({"enabled": "false", "routeSyncplay": "false"})
        self.assertFalse(manager.settings["enabled"])
        self.assertIsNone(manager.syncplay_proxy())
        manager.settings.update(enabled=True, routeSyncplay=True)
        self.assertIsNone(manager.effective_url())
        self.assertIs(manager.syncplay_proxy(), False)
        with self.assertRaises(ConnectionError):
            _HttpPool().open_stream(URL, {}, proxy_url=manager.effective_url())
        with self.assertRaises(ConnectionError):
            fetch_newer_stable("0.18.0", manager.effective_url())
        resolver = YouTubeResolver(proxy_getter=manager.effective_url)
        self.addCleanup(resolver.shutdown)
        self.assertTrue(resolver.resolve_payload(URL)["abort"])
        for raw in ("[]", '{"outbounds":[1]}', '{"outbounds":{}}'):
            with self.assertRaises(ValueError):
                validate_proxy_settings(dict(manager.settings, rawConfig=raw))
        manager._state = "connected"
        manager._active_url = "https://a%40b:c%25d@localhost:443"
        self.assertEqual(manager.syncplay_proxy(), ("https", "localhost", 443, "a@b", "c%d"))

    def test_update_check_uses_selected_proxy(self):
        with patch("curl_cffi.requests.get") as get:
            get.return_value.json.return_value = [{"tag_name": "v1.0.0"}]
            for scheme in ("http", "https", "socks5h"):
                proxy = f"{scheme}://localhost:9000"
                self.assertEqual(fetch_newer_stable("0.18.0", proxy), "1.0.0")
                self.assertEqual(get.call_args.kwargs["proxy"], proxy)

    def test_bad_settings_and_explicit_false(self):
        path = ConfigStore().path
        for invalid in ("[]", "null", '"oops"', '{"appearance": {"uiFontSize": 1e500}}'):
            path.write_text(invalid)
            self.assertEqual(ConfigStore().data["appearance"]["uiFontSize"], 13)
        path.write_text('{"appearance":{"debugMode":"false","slowOnDesync":"false"}}')
        saved = ConfigStore()
        saved.save()
        self.assertFalse(ConfigStore().data["appearance"]["slowOnDesync"])
        self.assertFalse(ConfigStore().data["appearance"]["debugMode"])

    def test_debug_export_privacy_and_reset(self):
        log = DebugLog()
        with redirect_stderr(io.StringIO()) as stderr:
            log.set_enabled(True)
            log.log("test", "old-event", url="https://private@example.test/private?sig=private",
                    err="Cookie: private", password="private", path="private.mp4", chunk=0)
            report = log.export_to_dir(self.root)
            self.assertIn("https://example.test", report.read_text())
            self.assertNotIn("private", report.read_text() + stderr.getvalue())
            self.assertIn("chunk=0", report.read_text())
            self.assertEqual(report.stat().st_mode & 0o777, 0o600)
            log.set_enabled(False)
            log.set_enabled(True)
            self.assertNotIn("old-event", log.build_report())

    def test_oversized_unread_events_and_unicode_separators(self):
        bridge = Bridge(self.root, keep=16)
        events = [{"s": "a\u2028b\u2029c\x85d"}, {"s": "я" * 100}]
        for event in events:
            bridge.emit(event)
        received, pos = bridge.read_new(0)
        self.assertEqual(received, events)
        bridge.emit(events[1])
        self.assertEqual(bridge.read_new(pos)[0], events[1:])

    def test_single_owner_even_before_listening_and_relative_path_handoff(self):
        path = self.root / "open.sock"
        first, second = FileBridge(path), FileBridge(path)
        self.addCleanup(first.stop)
        self.addCleanup(second.stop)
        self.assertTrue(first.reserve())
        self.assertFalse(second.start())
        self.assertTrue(first.start())
        second.stop()
        received = []
        first.opened.connect(lambda paths, token: received.append(paths), Qt.ConnectionType.DirectConnection)
        self.assertTrue(handoff(media_paths([" film.mkv "]), path))
        self.assertTrue(handoff([], path))
        self.assertEqual(received, [[os.path.abspath(" film.mkv ")], []])

    def test_fragmented_tracks_do_not_hide_muxed_fallback(self):
        muxed = {"url": "https://example.test/mux", "vcodec": "avc1.01", "acodec": "opus"}
        video = dict(muxed, acodec="none", fragments=[{}])
        audio = dict(muxed, vcodec="none")
        self.assertIsNone(build_edl_payload({"formats": [video, audio]}))
        self.assertIsNotNone(build_edl_payload({"formats": [video, audio, muxed]}))

    def test_evicted_track_can_be_reactivated_and_remains_seekable(self):
        server = StreamProxyServer()
        self.addCleanup(server.stop)
        with patch("yucha.stream_proxy.MAX_TOKENS", 1):
            old = server.register("https://example.test/video")
            server.register("https://example.test/other")
            self.assertIsNone(server._entry_for(old))
            server.activate({old: ("https://example.test/video", {})})
            entry = server._entry_for(old)
            self.assertEqual(entry.url, "https://example.test/video")
            server.register("https://example.test/last")
            self.assertIs(server._entry_for(old), entry)

    def test_invalidated_job_cannot_overwrite_replacement(self):
        resolver = YouTubeResolver()
        self.addCleanup(resolver.shutdown)
        started, finish = threading.Event(), threading.Event()
        self.addCleanup(finish.set)

        def extract(*args):
            if started.is_set():
                return {"title": "new"}
            started.set()
            finish.wait(5)
            return {"title": "old"}

        resolver._extract = extract
        title = Mock()
        first = resolver.prefetch(URL, title)
        self.assertTrue(started.wait(3))
        resolver.invalidate_url(URL)
        self.assertEqual(resolver.resolve_payload(URL), {"title": "new"})
        finish.set()
        self.assertIsNone(first.result(3))
        title.assert_not_called()
        self.assertEqual(resolver.get_cached_payload(URL), {"title": "new"})
        self.assertFalse(resolver._futures)
