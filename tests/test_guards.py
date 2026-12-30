# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later

import os
import sys
import tempfile
import unittest
from types import SimpleNamespace
from unittest.mock import Mock, patch
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
sys.path.insert(0, str(ROOT / "third_party" / "syncplay"))

from yucha import i18n
from yucha.app import App
from yucha.bridge import Bridge
from yucha.configstore import ConfigStore, dev_settings, port_number
from yucha.session import load_client_tls


class Guards(unittest.TestCase):
    def test_dev_config_clamps_sizes_and_ignores_malformed_rows(self):
        result = dev_settings({"bar": 500, "settings_w": "bad", "panel_alpha": -2, "gamma": 900, "chat_max": 9000, "bar_min": 9000,
                               "panel_center": True, "panel_drag": "false",
                               "alfa": {"size": 900, "family": "  Demo Sans  ", "dark": "invalid"},
                               "sub": "bad", "face": {"bg": []},
                               "bar_buttons": {"volume": False, "tracks": "false"}})
        self.assertEqual(result["bar"], 160)
        self.assertEqual(result["settings_w"], 580)
        self.assertEqual(result["panel_alpha"], 0)
        self.assertEqual(result["gamma"], 96)
        self.assertEqual(result["chat_max"], 2160)
        self.assertEqual(result["bar_min"], 3840)
        self.assertTrue(result["panel_center"])
        self.assertNotIn("panel_drag", result)
        self.assertEqual(result["alfa"], {"size": 96, "family": "Demo Sans"})
        self.assertNotIn("sub", result)
        self.assertEqual(result["bar_buttons"], {"volume": False})
        self.assertEqual(dev_settings(None), {})

    def test_language_file(self):
        i18n.use("English")
        self.assertEqual(i18n.tr(1), "Users")
        self.assertEqual(i18n.tr(38), "Language")
        self.assertEqual(i18n.languages()[0], "English")
        seen = set()
        for line in (i18n.FOLDER / "English.ini").read_text(encoding="utf-8").splitlines():
            line = line.strip()
            if not line or line.startswith(";") or line.startswith("#") or line.startswith("["):
                continue
            number, rest = line.split("=", 1)
            original, shown = rest.rsplit("=", 1)
            self.assertEqual(original.strip(), shown.strip())
            self.assertNotIn(number.strip(), seen)
            seen.add(number.strip())
        expected = set(range(1, 207)) | set(range(9000, 9014)) | set(range(9100, 9139)) | set(range(9200, 9209)) | set(range(9300, 9316)) | set(range(9320, 9346)) | set(range(9400, 9412)) | set(range(9500, 9519))
        self.assertEqual({int(code) for code in seen}, expected)
        russian = (i18n.FOLDER / "Russian.ini").read_text(encoding="utf-8-sig")
        codes = [int(line.split("=", 1)[0]) for line in russian.splitlines() if line[:1].isdigit()]
        self.assertCountEqual(codes, expected)

    def test_system_locale_and_format_fields_preserve_translation_safety(self):
        with patch.dict(os.environ, {"LANGUAGE": "de:ru-RU", "LC_ALL": "en_US.UTF-8"}):
            self.assertEqual(i18n.system_language(), "Russian")
            i18n.use("System")
            self.assertEqual(i18n.current(), "Russian")
        try:
            for translated in ("{user}", "{name!r}", "{name:>10}", "{name"):
                self.assertFalse(i18n._same_fields("{name}", translated))
            self.assertTrue(i18n._same_fields("{name}: {0:.2f}", "{0:.2f} — {name}"))
            self.assertIsNone(i18n._file("../English"))
        finally:
            i18n.use("English")

    def test_russian_keeps_the_same_ids(self):
        def rows(name):
            found = {}
            for line in (i18n.FOLDER / name).read_text(encoding="utf-8").splitlines():
                line = line.strip()
                if not line or line.startswith(";") or line.startswith("#") or line.startswith("["):
                    continue
                number, rest = line.split("=", 1)
                original, shown = rest.rsplit("=", 1)
                found[number.strip()] = (original, shown)
            return found

        english = rows("English.ini")
        russian = rows("Russian.ini")
        self.assertEqual(set(english), set(russian))
        for number, (original, shown) in english.items():
            self.assertEqual(original, russian[number][0])
            self.assertEqual(original.count("{}"), russian[number][1].count("{}"))
            self.assertEqual(original.count("{}"), shown.count("{}"))
        previous = i18n.FOLDER
        try:
            with tempfile.TemporaryDirectory() as tmp:
                folder = Path(tmp)
                (folder / "English.ini").write_text(
                    "1 = Users = Users\n14 = Track {} = Track {}\n",
                    encoding="utf-8",
                )
                (folder / "Demo.ini").write_text(
                    "; note\n\n1 = Users = People\n 3 = Chat = Chat \n"
                    "2 = A = B = Playlist\n[side]\n14 = Track {} = Track\n"
                    "= Skip = Skip\nNoEquals\n",
                    encoding="utf-8",
                )
                i18n.FOLDER = folder
                self.assertEqual(i18n.languages(), ["English", "Demo"])
                i18n.use("Demo")
                self.assertEqual(i18n.current(), "Demo")
                self.assertEqual(i18n.tr(1), "People")
                self.assertEqual(i18n.tr(3), "Chat")
                self.assertEqual(i18n.tr(2), "Playlist")
                self.assertEqual(i18n.tr(99), "99")
                self.assertEqual(i18n.trf(14, 4), "Track 4")
                i18n.use("Nope")
                self.assertEqual(i18n.current(), "English")
                self.assertEqual(i18n.tr(1), "Users")
                i18n.use("../outside")
                self.assertEqual(i18n.current(), "English")
        finally:
            i18n.FOLDER = previous
            i18n.use("English")

    def test_room_only_change_does_not_report_a_network_reconnection(self):
        client = Mock()
        client._running = True
        client._config = {"host": "example.test", "port": 8999}
        client.getUsername.return_value = "me"
        client._serverPassword = None
        app = SimpleNamespace(client=client, bridge=Mock())
        App._connect(app, "example.test", 8999, "me", "new-room", "")
        app.bridge.emit.assert_not_called()
        client.sendRoom.assert_called_once()
        client.stop.assert_not_called()

    def test_port(self):
        self.assertIsNone(port_number("abc"))
        self.assertEqual(port_number("8999"), 8999)
        self.assertEqual(port_number(8999), 8999)
        self.assertIsNone(port_number(0))
        self.assertIsNone(port_number(65536))
        self.assertIsNone(port_number(""))

    def test_font_clamp(self):
        previous = os.environ.get("XDG_CONFIG_HOME")
        with tempfile.TemporaryDirectory() as tmp:
            os.environ["XDG_CONFIG_HOME"] = tmp
            folder = Path(tmp) / "yucha"
            folder.mkdir()
            (folder / "config.json").write_text(
                '{"appearance": {"uiFontSize": "large", "chatFontSize": 99, "mainPanel": "invalid"}}',
                encoding="utf-8",
            )
            store = ConfigStore()
            self.assertEqual(store.data["appearance"]["uiFontSize"], 13)
            self.assertEqual(store.data["appearance"]["chatFontSize"], 20)
            self.assertEqual(store.data["appearance"]["mainPanel"], "right")
        if previous is None:
            os.environ.pop("XDG_CONFIG_HOME", None)
        else:
            os.environ["XDG_CONFIG_HOME"] = previous

    def test_missing_cert_is_not_encrypted(self):
        self.assertIsNone(load_client_tls("example.test", "/no/such/yucha-certs.pem"))

    def test_bridge_trim_does_not_replay(self):
        with tempfile.TemporaryDirectory() as tmp:
            bridge = Bridge(Path(tmp), keep=120)
            for index in range(3):
                bridge.emit({"e": "old", "i": index})
            events, pos = bridge.read_new(0)
            self.assertEqual([item["i"] for item in events], [0, 1, 2])
            bridge.emit({"e": "new", "i": 9, "pad": "x" * 80})
            fresh, pos = bridge.read_new(pos)
            self.assertTrue(fresh)
            self.assertTrue(all(item["e"] == "new" for item in fresh))
            self.assertEqual(bridge.read_new(pos)[0], [])
            again, end = bridge.read_new(0)
            self.assertEqual(bridge.read_new(end)[0], [])
            self.assertEqual(len(again), len({item["i"] for item in again}))

    def test_partial_appearance_command_preserves_existing_settings(self):
        with tempfile.TemporaryDirectory() as tmp, patch.dict(os.environ, {"XDG_CONFIG_HOME": tmp}):
            store = ConfigStore()
            store.data["appearance"].update({
                "autoplayNext": True,
                "volumeMax": 120,
                "volumeOverlay": "vertical",
                "subFontSize": 57,
                "subColor": "#112233",
            })
            app = SimpleNamespace(store=store, client=SimpleNamespace(_config={}))
            App.on_command(app, {"c": "appearance", "theme": "light"})
            saved = ConfigStore().data["appearance"]
            self.assertEqual(saved["theme"], "light")
            self.assertTrue(saved["autoplayNext"])
            self.assertEqual(saved["volumeMax"], 120)
            self.assertEqual(saved["volumeOverlay"], "vertical")
            self.assertEqual(saved["subFontSize"], 57)
            self.assertEqual(saved["subColor"], "#112233")

    def test_cancelling_pending_connect_does_not_kill_replacement_connection(self):
        from twisted.internet.defer import CancelledError, Deferred
        from twisted.python.failure import Failure
        from yucha.session import _keep_window_on_login_failure, connect_network

        client = Mock()
        client._running = False
        client._proxy_spec = None
        client._config = {"room": "room"}
        client.stop = Mock()
        _keep_window_on_login_failure(client)
        pending = []

        class FakeService:
            def __init__(self, endpoint, factory, retryPolicy=None):
                self.deferred = Deferred()
                pending.append((self, self.deferred))

            def whenConnected(self, **kwargs):
                return self.deferred

            def startService(self):
                pass

            def stopService(self):
                if not self.deferred.called:
                    self.deferred.errback(Failure(CancelledError()))

        scheduled = []
        with patch("yucha.session.ClientService", FakeService), \
                patch("yucha.session.HostnameEndpoint"), \
                patch("yucha.session.load_client_tls", return_value=None), \
                patch("yucha.session.reactor.callLater", side_effect=lambda delay, fn, *args: scheduled.append((fn, args))):
            connect_network(client, "first.test", 8999)
            first_service, first_deferred = pending[0]
            client.stop(True)
            connect_network(client, "second.test", 8999)
            second_service, _second_deferred = pending[1]
            # Simulate a non-cancellation errback arriving late from the superseded service.
            if not first_deferred.called:
                first_deferred.errback(RuntimeError("stale"))
            for fn, args in scheduled:
                fn(*args)
            self.assertIs(client._reconnectingService, second_service)
            self.assertTrue(client._running)
            client.ui.showErrorMessage.assert_not_called()

    def test_volume_max_allows_200_and_room_client_shares_youtube(self):
        with tempfile.TemporaryDirectory() as tmp, patch.dict(os.environ, {"XDG_CONFIG_HOME": tmp}):
            store = ConfigStore()
            app = SimpleNamespace(store=store, client=SimpleNamespace(_config={}))
            App.on_command(app, {"c": "appearance", "volumeMax": 200})
            self.assertEqual(ConfigStore().data["appearance"]["volumeMax"], 200)
            App.on_command(app, {"c": "appearance", "volumeMax": 250})
            self.assertEqual(ConfigStore().data["appearance"]["volumeMax"], 200)

        from yucha.session import RoomClient

        base_playlist = Mock()
        fake = SimpleNamespace(
            playlist=SimpleNamespace(changePlaylist=base_playlist, _playlist=[]),
            userlist=SimpleNamespace(currentUser=SimpleNamespace(username="me")),
            _event_bridge=Mock(),
            _base_change_playlist=base_playlist,
            _running=True,
            _protocol=SimpleNamespace(logged=True, setPlaylist=Mock()),
            sharedPlaylistIsEnabled=lambda: True,
            sendChat=Mock(),
        )
        fake._on_playlist_change = lambda files, username=None, resetIndex=False: RoomClient._on_playlist_change(
            fake, files, username, resetIndex
        )
        self.assertTrue(RoomClient.share_youtube(fake, "https://youtu.be/dQw4w9WgXcQ?t=10"))
        fake._protocol.setPlaylist.assert_called_once_with(["https://www.youtube.com/watch?v=dQw4w9WgXcQ"])

        RoomClient._on_playlist_change(fake, ["https://www.youtube.com/watch?v=dQw4w9WgXcQ"], "me")
        fake._event_bridge.emit.assert_not_called()

        RoomClient._on_playlist_change(fake, ["https://www.youtube.com/watch?v=dQw4w9WgXcQ"], "friend")
        RoomClient._on_playlist_change(fake, ["https://www.youtube.com/watch?v=dQw4w9WgXcQ"], "friend")
        self.assertEqual(fake._event_bridge.emit.call_count, 2)
        fake._event_bridge.emit.assert_called_with({
            "e": "shared-youtube",
            "url": "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "user": "friend",
        })

        base_playlist.reset_mock()
        RoomClient._on_playlist_change(fake, ["/tmp/local.mkv"], "friend")
        base_playlist.assert_called_once_with(["/tmp/local.mkv"], "friend", False)


if __name__ == "__main__":
    unittest.main()
