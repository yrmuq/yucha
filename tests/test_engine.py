# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later

import io
import json
import os
import tempfile
import threading
import unittest
from contextlib import redirect_stderr
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

from PySide6.QtCore import QMimeData, QUrl

from yucha.engine import Picture, _hardware_decoding, _player_log
from yucha.system import FILE_TRANSFER_MIME


class EngineTests(unittest.TestCase):
    def test_drop_prefers_portal_paths_and_rejects_a_transfer_key_as_a_filename(self):
        picture = SimpleNamespace(filesDropped=Mock())
        event = Mock()
        mime = QMimeData()
        event.mimeData.return_value = mime
        mime.setData(FILE_TRANSFER_MIME, b"abc123")
        Picture.dragEnterEvent(picture, event)
        event.acceptProposedAction.assert_called_once_with()
        path = "/run/user/1000/doc/abc/Video #1.mkv"
        with patch("yucha.system._call", return_value=[[path]]) as call:
            Picture.dropEvent(picture, event)
        picture.filesDropped.emit.assert_called_once_with([path])
        call.assert_called_once_with(
            "org.freedesktop.portal.Documents", "/org/freedesktop/portal/documents",
            "org.freedesktop.portal.FileTransfer", "RetrieveFiles", ["abc123", {}])

        picture.filesDropped.reset_mock()
        mime.setUrls([QUrl("abc123")])
        with patch("yucha.system._call", return_value=None), redirect_stderr(io.StringIO()) as output:
            Picture.dropEvent(picture, event)
        picture.filesDropped.emit.assert_called_once_with([])
        self.assertIn("YUCHA-171", output.getvalue())

    def test_youtube_auth_log_reports_once_and_keeps_unrelated_errors_in_stderr(self):
        engine = SimpleNamespace(youtube_auth_failed=False, youtubeAuthRequired=Mock())
        bot = "ERROR: [youtube] video: Sign in to confirm you’re not a bot."
        with redirect_stderr(io.StringIO()) as output:
            Picture._on_log(engine, "error", "ytdl_hook", bot)
            Picture._on_log(engine, "error", "ytdl_hook", bot)
            Picture._on_log(engine, "error", "ffmpeg", "HTTP error 403 Forbidden")
            Picture._on_log(engine, "error", "ytdl_hook", "Sign in to confirm your age.")
        engine.youtubeAuthRequired.emit.assert_called_once_with()
        self.assertTrue(engine.youtube_auth_failed)
        self.assertIn("HTTP error 403 Forbidden", output.getvalue())
        self.assertIn("confirm your age", output.getvalue())

    def test_youtube_load_error_reports_once_for_non_bot_ytdl_failures(self):
        engine = SimpleNamespace(youtube_auth_failed=False, youtube_load_failed=False,
                                 youtubeAuthRequired=Mock(), youtubeLoadFailed=Mock())
        with redirect_stderr(io.StringIO()):
            Picture._on_log(engine, "error", "ytdl_hook", "ERROR: [youtube] vid123: Video unavailable")
            Picture._on_log(engine, "error", "ytdl_hook", "youtube-dl failed: unexpected error occurred")
        engine.youtubeAuthRequired.emit.assert_not_called()
        engine.youtubeLoadFailed.emit.assert_called_once_with("Video unavailable")
        self.assertTrue(engine.youtube_load_failed)

    def test_cdn_denial_is_retried_without_leaving_video_missing_or_retrying_forever(self):
        video = b"YUV4MPEG2 W2 H2 F25:1 Ip A1:1 C420jpeg\n" + (b"FRAME\n" + bytes([128]) * 6) * 50
        for retry, permanent, expected_requests in ((False, False, 1), (True, False, 2), (True, True, 3)):
            with self.subTest(retry=retry, permanent=permanent):
                requests = []

                class Handler(BaseHTTPRequestHandler):
                    def log_message(self, *args):
                        pass

                    def do_GET(self):
                        requests.append(self.path)
                        denied = permanent or len(requests) == 1
                        body = b"" if denied else video
                        self.send_response(403 if denied else 200)
                        self.send_header("Content-Length", str(len(body)))
                        self.end_headers()
                        self.wfile.write(body)

                server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
                worker = threading.Thread(target=server.serve_forever, daemon=True)
                worker.start()
                try:
                    with tempfile.TemporaryDirectory() as runtime, \
                            patch.dict(os.environ, {"XDG_CONFIG_HOME": runtime}):
                        engine = SimpleNamespace(ipc_path=Path(runtime) / "mpv.sock", _on_log=_player_log)
                        Picture._start_engine(engine)
                        player = engine.mpv
                        try:
                            player.vo, player.ao, player.hwdec = "null", "null", "no"
                            player.ytdl, player.pause = False, True
                            if not retry:
                                player.stream_lavf_o = {}
                            settled = threading.Event()
                            frames = []

                            @player.property_observer("video-out-params")
                            def on_video(_name, params):
                                if params:
                                    frames.append(params)
                                    settled.set()

                            @player.event_callback("end-file")
                            def on_end(_event):
                                settled.set()

                            player.play("http://127.0.0.1:{}/video.y4m".format(server.server_port))
                            self.assertTrue(settled.wait(5), "HTTP retries did not finish")
                            self.assertEqual(bool(frames), retry and not permanent)
                            self.assertEqual(requests, ["/video.y4m"] * expected_requests)
                        finally:
                            player.terminate()
                finally:
                    server.shutdown()
                    server.server_close()
                    worker.join()

    def test_youtube_selects_default_quality_without_an_external_ffmpeg(self):
        from yt_dlp import YoutubeDL

        with tempfile.TemporaryDirectory() as runtime, patch.dict(os.environ, {"XDG_CONFIG_HOME": runtime}):
            engine = SimpleNamespace(ipc_path=Path(runtime) / "mpv.sock", _on_log=_player_log)
            Picture._start_engine(engine)
            try:
                info = {"id": "test", "title": "Test", "formats": [
                    {"format_id": "18", "url": "https://example.test/360", "ext": "mp4",
                     "vcodec": "avc1", "acodec": "mp4a", "height": 360},
                    {"format_id": "140", "url": "https://example.test/audio", "ext": "m4a",
                     "vcodec": "none", "acodec": "mp4a", "abr": 128},
                    {"format_id": "398", "url": "https://example.test/720", "ext": "mp4",
                     "vcodec": "av01", "acodec": "none", "height": 720},
                ]}
                with patch("yt_dlp.YoutubeDL.FFmpegMergerPP") as merger, \
                        YoutubeDL({"format": engine.mpv.ytdl_format, "quiet": True}, auto_init=False) as downloader:
                    merger.return_value.available = False
                    result = downloader.process_ie_result(info, download=False)
                self.assertEqual([track["format_id"] for track in result["requested_formats"]], ["398", "140"])
            finally:
                engine.mpv.terminate()

    def test_hardware_decoding_follows_the_active_rendering_gpu(self):
        for vendor, renderer, expected in (
            ("AMD", "AMD Radeon RX 7800 XT", ("vaapi,vaapi-copy", "vaapi")),
            ("Mesa/X.org", "AMD Radeon Graphics", ("vaapi,vaapi-copy", "vaapi")),
            ("Intel", "Mesa Intel Iris Xe", ("vaapi,vaapi-copy", "vaapi")),
            ("NVIDIA Corporation", "NVIDIA GeForce RTX 4060", ("nvdec,nvdec-copy", "cuda")),
            ("Mesa", "llvmpipe (LLVM 19.1.7)", ("no", "no")),
            (None, None, ("auto-safe", "auto")),
        ):
            with self.subTest(vendor=vendor, renderer=renderer):
                self.assertEqual(_hardware_decoding(vendor, renderer), expected)

    def test_playback_failure_reaches_stderr_with_terminal_disabled(self):
        with tempfile.TemporaryDirectory() as runtime, redirect_stderr(io.StringIO()) as output, \
                patch.dict(os.environ, {"XDG_CONFIG_HOME": runtime}):
            engine = SimpleNamespace(ipc_path=Path(runtime) / "mpv.sock", _on_log=_player_log)
            Picture._start_engine(engine)
            try:
                ended = threading.Event()

                @engine.mpv.event_callback("end-file")
                def on_end(_event):
                    ended.set()

                engine.mpv.play(str(Path(runtime) / "missing.mp4"))
                self.assertTrue(ended.wait(5), "libmpv did not finish the failed load")
            finally:
                engine.mpv.terminate()
            self.assertIn("libmpv [", output.getvalue())
            self.assertRegex(output.getvalue(), r"(?:Cannot|Failed to) open")
            self.assertNotIn(runtime, output.getvalue())
            self.assertNotIn("missing.mp4", output.getvalue())

    def test_yucha_stream_lua_resolves_and_streams_through_local_proxy(self):
        from yucha.stream_proxy import StreamProxyServer
        from yucha.youtube import edl_escape

        video = b"YUV4MPEG2 W2 H2 F25:1 Ip A1:1 C420jpeg\n" + (b"FRAME\n" + bytes([128]) * 6) * 50
        pre_video = b"YUV4MPEG2 W4 H2 F25:1 Ip A1:1 C420jpeg\n" + (b"FRAME\n" + bytes([128]) * 12) * 50
        media_requests = []

        class MediaHandler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                media_requests.append(self.path)
                payload = pre_video if self.path.startswith("/pre.y4m") else video
                self.send_response(200)
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)

        server = ThreadingHTTPServer(("127.0.0.1", 0), MediaHandler)
        worker = threading.Thread(target=server.serve_forever, daemon=True)
        worker.start()
        resolve_calls = []

        proxy = StreamProxyServer()

        class FakeResolver:
            def resolve_payload(self, url):
                resolve_calls.append(url)
                proxied = proxy.register(f"http://127.0.0.1:{server.server_port}/video.y4m")
                return {
                    "url": url,
                    "edl": "edl://!new_stream;!no_clip;!delay_open,media_type=video,codec=null,w=2,h=2,fps=25;!track_meta,flags=default;" + edl_escape(proxied),
                    "title": "Hooked Video",
                }

        proxy.set_resolver(FakeResolver())
        port = proxy.start()
        try:
            with tempfile.TemporaryDirectory() as runtime, patch.dict(os.environ, {"XDG_CONFIG_HOME": runtime}):
                from yucha.diagnostics import diag

                engine = SimpleNamespace(
                    ipc_path=Path(runtime) / "mpv.sock",
                    _on_log=_player_log,
                    _proxy_port=port,
                    _resolver=FakeResolver(),
                )
                diag.set_enabled(True)
                Picture._start_engine(engine)
                player = engine.mpv
                try:
                    player.vo, player.ao, player.hwdec = "null", "null", "no"
                    player.pause = True
                    video_ready = threading.Event()
                    expected_w = [2]
                    frames = []

                    @player.property_observer("video-out-params")
                    def on_video(_name, params):
                        if params and params.get("w") == expected_w[0]:
                            frames.append(params)
                            video_ready.set()

                    player.play("https://www.youtube.com/watch?v=jNQXAC9IVRw")
                    self.assertTrue(video_ready.wait(8), "yucha_stream.lua hook did not finish playback load")
                    self.assertTrue(frames, "Expected decoded video frames through StreamProxyServer")
                    self.assertEqual(resolve_calls, ["https://www.youtube.com/watch?v=jNQXAC9IVRw"])
                    self.assertIn("/video.y4m", media_requests)

                    # Also verify pre-pushed set_resolved payload hits synchronously without re-resolving.
                    pre_url = "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
                    proxied_pre = proxy.register(f"http://127.0.0.1:{server.server_port}/pre.y4m")
                    Picture.set_resolved(
                        engine,
                        json.dumps({
                            "url": pre_url,
                            "edl": "edl://!new_stream;!no_clip;!delay_open,media_type=video,codec=null,w=4,h=2,fps=25;!track_meta,flags=default;" + edl_escape(proxied_pre),
                            "title": "Pre-pushed",
                        }),
                    )
                    frames.clear()
                    expected_w[0] = 4
                    video_ready.clear()
                    player.play(pre_url)
                    self.assertTrue(video_ready.wait(8), "pre-pushed yucha_stream.lua load did not finish")
                    self.assertTrue(frames, "Expected decoded video frames from pre-pushed set_resolved")
                    self.assertEqual(frames[-1].get("w"), 4)
                    self.assertEqual(resolve_calls, ["https://www.youtube.com/watch?v=jNQXAC9IVRw"])
                    self.assertIn("/pre.y4m", media_requests)
                finally:
                    diag.set_enabled(False)
                    player.terminate()
        finally:
            proxy.stop()
            server.shutdown()
            server.server_close()
            worker.join()

    def test_wheel_event_changes_volume_by_five_up_to_200(self):
        picture = SimpleNamespace(
            mpv=Mock(),
            cached=lambda name: (True, 196.0) if name == "volume" else ((True, 200.0) if name == "volume-max" else (False, None)),
            volumeChanged=Mock(),
        )
        event = Mock()
        event.angleDelta.return_value = SimpleNamespace(y=lambda: 120)
        Picture.wheelEvent(picture, event)
        picture.mpv.command.assert_called_once_with("add", "volume", 5.0)
        picture.volumeChanged.emit.assert_called_once_with(200)
        event.accept.assert_called_once_with()

        picture.mpv.reset_mock()
        picture.volumeChanged.reset_mock()
        event.reset_mock()
        picture.cached = lambda name: (True, 50.0) if name == "volume" else ((True, 200.0) if name == "volume-max" else (False, None))
        event.angleDelta.return_value = SimpleNamespace(y=lambda: -120)
        Picture.wheelEvent(picture, event)
        picture.mpv.command.assert_called_once_with("add", "volume", -5.0)
        picture.volumeChanged.emit.assert_called_once_with(45)
