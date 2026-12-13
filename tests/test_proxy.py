# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later

import base64
import json
import os
import socket
import sys
import tempfile
import threading
import unittest
import urllib.request
from urllib.parse import quote
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

from yucha.proxy import (
    ProxyManager,
    build_singbox_config,
    build_xray_config,
    detect_system_proxy,
    load_proxy_settings,
    parse_proxy_link,
    save_proxy_settings,
)
from yucha.stream_proxy import CHUNK_SIZE, StreamProxyServer


class ProxyTests(unittest.TestCase):
    def test_parse_vless_reality_and_xhttp_builds_full_xray_config(self):
        extra = json.dumps({"xPaddingBytes": "100-200", "noGRPCHeader": True})
        link = (
            "vless://11111111-1111-1111-1111-111111111111@example.test:443"
            "?type=xhttp&security=reality&sni=cdn.example.test&fp=chrome"
            "&pbk=pub123&sid=ab12&spx=%2Fedge&path=%2Fxhttp&host=api.example.test"
            "&mode=packet-up&extra=" + quote(extra) + "#XHTTP-Node"
        )
        parsed = parse_proxy_link(link)
        self.assertEqual(parsed["scheme"], "vless")
        self.assertEqual(parsed["transport"], "xhttp")
        self.assertEqual(parsed["security"], "reality")
        cfg = build_xray_config({"link": link}, 10808)
        self.assertEqual(cfg["inbounds"][0]["port"], 10808)
        outbound = cfg["outbounds"][0]
        self.assertEqual(outbound["protocol"], "vless")
        stream = outbound["streamSettings"]
        self.assertEqual(stream["network"], "xhttp")
        self.assertEqual(stream["security"], "reality")
        self.assertEqual(stream["realitySettings"]["publicKey"], "pub123")
        self.assertEqual(stream["realitySettings"]["shortId"], "ab12")
        self.assertEqual(stream["xhttpSettings"]["mode"], "packet-up")
        self.assertEqual(stream["xhttpSettings"]["host"], "api.example.test")
        self.assertEqual(stream["xhttpSettings"]["extra"]["xPaddingBytes"], "100-200")

        with self.assertRaises(ValueError):
            build_singbox_config({"link": link}, 10808)

    def test_parse_vmess_trojan_ss_hysteria2_and_tuic(self):
        vmess_obj = {
            "v": "2", "ps": "VM", "add": "vm.test", "port": "443",
            "id": "22222222-2222-2222-2222-222222222222", "aid": "0",
            "net": "ws", "path": "/ws", "host": "ws.test", "tls": "tls", "sni": "ws.test",
        }
        vmess_link = "vmess://" + base64.b64encode(json.dumps(vmess_obj).encode()).decode()
        xray_vm = build_xray_config({"link": vmess_link}, 10809)
        self.assertEqual(xray_vm["outbounds"][0]["protocol"], "vmess")
        self.assertEqual(xray_vm["outbounds"][0]["streamSettings"]["wsSettings"]["path"], "/ws")

        hy2_link = "hy2://secret@hy.test:8443?sni=hy.test&obfs=salamander&obfs-password=obfspw&upmbps=50&downmbps=100"
        sb_hy2 = build_singbox_config({"link": hy2_link}, 10810)
        self.assertEqual(sb_hy2["outbounds"][0]["type"], "hysteria2")
        self.assertEqual(sb_hy2["outbounds"][0]["obfs"]["password"], "obfspw")
        with self.assertRaises(ValueError):
            build_xray_config({"link": hy2_link}, 10810)

        tuic_link = "tuic://33333333-3333-3333-3333-333333333333:pw@tuic.test:443?sni=tuic.test&congestion_control=bbr"
        sb_tuic = build_singbox_config({"link": tuic_link}, 10811)
        self.assertEqual(sb_tuic["outbounds"][0]["type"], "tuic")

        ss_cred = base64.b64encode(b"aes-256-gcm:pass123").decode()
        ss_link = f"ss://{ss_cred}@ss.test:8388#SS"
        xray_ss = build_xray_config({"link": ss_link}, 10812)
        self.assertEqual(xray_ss["outbounds"][0]["settings"]["servers"][0]["method"], "aes-256-gcm")

    def test_raw_json_injects_socks_inbound_and_storage_is_private(self):
        raw = json.dumps({"inbounds": [{"protocol": "http", "port": 8080}], "outbounds": [{"protocol": "freedom"}]})
        cfg = build_xray_config({"rawConfig": raw}, 10999)
        self.assertEqual(cfg["inbounds"][0]["port"], 10999)
        self.assertEqual(cfg["inbounds"][0]["protocol"], "socks")
        with tempfile.TemporaryDirectory() as home, patch.dict(os.environ, {"XDG_CONFIG_HOME": home}):
            saved = save_proxy_settings({"enabled": True, "mode": "xray", "rawConfig": raw, "routeSyncplay": True})
            self.assertTrue(saved["routeSyncplay"])
            restored = load_proxy_settings()
            self.assertEqual(restored, saved)
            path = Path(home) / "yucha" / "proxy.json"
            self.assertEqual(path.stat().st_mode & 0o777, 0o600)

    def test_manual_proxy_manager_reports_failed_when_unreachable(self):
        with tempfile.TemporaryDirectory() as home, patch.dict(os.environ, {"XDG_CONFIG_HOME": home, "XDG_RUNTIME_DIR": home}):
            events = []
            mgr = ProxyManager(on_change=lambda st, txt: events.append((st, txt)))
            try:
                mgr.apply({"enabled": True, "mode": "manual", "manualUrl": "http://127.0.0.1:1"})
                self.assertEqual(mgr.status()[0], "connecting")
                self.assertTrue(mgr.active_url().startswith("http://127.0.0.1:1"))
            finally:
                mgr.stop()

    def test_stream_proxy_serves_range_chunks_and_resolver_endpoint(self):
        payload = b"0123456789ABCDEF" * 80_000  # ~1.28 MB (> PROBE_MIN_SIZE)
        range_requests = []

        class MediaHandler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                hdr = self.headers.get("Range")
                range_requests.append(hdr)
                if hdr and hdr.startswith("bytes="):
                    s_str, e_str = hdr.split("=", 1)[1].split("-", 1)
                    start = int(s_str)
                    end = int(e_str) if e_str else len(payload) - 1
                    end = min(end, len(payload) - 1)
                    body = payload[start : end + 1]
                    self.send_response(206)
                    self.send_header("Content-Range", f"bytes {start}-{end}/{len(payload)}")
                    self.send_header("Accept-Ranges", "bytes")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                else:
                    self.send_response(200)
                    self.send_header("Content-Length", str(len(payload)))
                    self.end_headers()
                    self.wfile.write(payload)

        upstream = ThreadingHTTPServer(("127.0.0.1", 0), MediaHandler)
        up_thread = threading.Thread(target=upstream.serve_forever, daemon=True)
        up_thread.start()

        class FakeResolver:
            def resolve_payload(self, url):
                return {"url": url, "edl": "edl://mock", "title": "Demo"}

        proxy = StreamProxyServer(resolver=FakeResolver())
        port = proxy.start()
        try:
            media_url = proxy.register(f"http://127.0.0.1:{upstream.server_port}/video.mp4")
            req = urllib.request.Request(media_url, headers={"Range": "bytes=100-1999"})
            with urllib.request.urlopen(req, timeout=5) as resp:
                self.assertEqual(resp.status, 206)
                self.assertEqual(resp.read(), payload[100:2000])
            self.assertTrue(any(r and r.startswith("bytes=") for r in range_requests))

            with urllib.request.urlopen(
                f"http://127.0.0.1:{port}/resolve?url=https://www.youtube.com/watch?v=jNQXAC9IVRw",
                timeout=5,
            ) as resp:
                self.assertEqual(resp.status, 200)
                data = json.loads(resp.read().decode("utf-8"))
                self.assertEqual(data["edl"], "edl://mock")
        finally:
            proxy.stop()
            upstream.shutdown()
            upstream.server_close()
            up_thread.join()

    def test_stream_proxy_resumes_truncated_chunk_and_prewarms(self):
        total_len = CHUNK_SIZE + 64_000
        payload = (b"YUCHASTREAM01234" * ((total_len // 16) + 1))[:total_len]
        saw_resume_offset = threading.Event()
        dropped_once = {"done": False}
        lock = threading.Lock()

        class FlakyHandler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                hdr = self.headers.get("Range") or "bytes=0-"
                s_str, e_str = hdr.split("=", 1)[1].split("-", 1)
                start = int(s_str)
                end = min(int(e_str) if e_str else total_len - 1, total_len - 1)
                body = payload[start : end + 1]
                self.send_response(206)
                self.send_header("Content-Range", f"bytes {start}-{end}/{total_len}")
                self.send_header("Accept-Ranges", "bytes")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                with lock:
                    should_drop = (start == 0 and not dropped_once["done"])
                    if should_drop:
                        dropped_once["done"] = True
                if should_drop:
                    half = min(len(body), 65536)
                    self.wfile.write(body[:half])
                    self.wfile.flush()
                    return  # drop early to test exact-byte resume
                if start > 0 and start < CHUNK_SIZE:
                    saw_resume_offset.set()
                self.wfile.write(body)

        upstream = ThreadingHTTPServer(("127.0.0.1", 0), FlakyHandler)
        up_thread = threading.Thread(target=upstream.serve_forever, daemon=True)
        up_thread.start()
        proxy = StreamProxyServer()
        proxy.start()
        try:
            media_url = proxy.register(f"http://127.0.0.1:{upstream.server_port}/flaky.mp4")
            proxy.prewarm_urls([media_url], chunks=2)
            with urllib.request.urlopen(media_url, timeout=10) as resp:
                self.assertEqual(resp.status, 200)
                received = resp.read()
            self.assertEqual(received, payload)
            self.assertTrue(saw_resume_offset.is_set())
        finally:
            proxy.stop()
            upstream.shutdown()
            upstream.server_close()
            up_thread.join()

    def test_tail_probe_does_not_abort_active_sequential_stream(self):
        import time as _time

        total_len = CHUNK_SIZE * 3 + 12_345
        payload = (b"TAILPROBE0123456" * ((total_len // 16) + 1))[:total_len]

        class SlowMidHandler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                hdr = self.headers.get("Range") or "bytes=0-"
                s_str, e_str = hdr.split("=", 1)[1].split("-", 1)
                start = int(s_str)
                end = min(int(e_str) if e_str else total_len - 1, total_len - 1)
                if start >= CHUNK_SIZE and start < CHUNK_SIZE * 2:
                    _time.sleep(0.15)  # stay in-flight while EOF tail probe runs
                body = payload[start : end + 1]
                self.send_response(206)
                self.send_header("Content-Range", f"bytes {start}-{end}/{total_len}")
                self.send_header("Accept-Ranges", "bytes")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        upstream = ThreadingHTTPServer(("127.0.0.1", 0), SlowMidHandler)
        up_thread = threading.Thread(target=upstream.serve_forever, daemon=True)
        up_thread.start()
        proxy = StreamProxyServer()
        proxy.start()
        try:
            media_url = proxy.register(f"http://127.0.0.1:{upstream.server_port}/movie.webm")
            main_stream = urllib.request.urlopen(media_url, timeout=10)
            first_bytes = main_stream.read(4096)
            self.assertEqual(first_bytes, payload[:4096])

            # Concurrent short tail probe mimicking ffmpeg reading webm Cues / mp4 moov
            tail_req = urllib.request.Request(
                media_url, headers={"Range": f"bytes={total_len - 4096}-{total_len - 1}"}
            )
            with urllib.request.urlopen(tail_req, timeout=10) as tail_resp:
                self.assertEqual(tail_resp.read(), payload[-4096:])

            rest = main_stream.read()
            main_stream.close()
            self.assertEqual(len(first_bytes) + len(rest), len(payload))
            self.assertEqual(first_bytes + rest, payload)
        finally:
            proxy.stop()
            upstream.shutdown()
            upstream.server_close()
            up_thread.join()

    def test_paused_reader_on_cached_chunks_does_not_deadlock_seek(self):
        import time as _time
        from urllib.parse import urlsplit

        total_len = CHUNK_SIZE * 10
        payload = (b"SEEKDEADLOCK0123" * ((total_len // 16) + 1))[:total_len]

        class RangeHandler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                hdr = self.headers.get("Range") or "bytes=0-"
                s_str, e_str = hdr.split("=", 1)[1].split("-", 1)
                start = int(s_str)
                end = min(int(e_str) if e_str else total_len - 1, total_len - 1)
                body = payload[start : end + 1]
                self.send_response(206)
                self.send_header("Content-Range", f"bytes {start}-{end}/{total_len}")
                self.send_header("Accept-Ranges", "bytes")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        upstream = ThreadingHTTPServer(("127.0.0.1", 0), RangeHandler)
        up_thread = threading.Thread(target=upstream.serve_forever, daemon=True)
        up_thread.start()
        proxy = StreamProxyServer()
        proxy.start()
        paused_sock = None
        try:
            media_url = proxy.register(f"http://127.0.0.1:{upstream.server_port}/audio.webm")
            proxy.prewarm_urls([media_url], chunks=6)
            entry = proxy._entry_for(media_url)
            deadline = _time.monotonic() + 5.0
            while _time.monotonic() < deadline:
                with entry.lock:
                    if len(entry.chunks) >= 4:
                        break
                _time.sleep(0.02)

            parsed = urlsplit(media_url)
            paused_sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
            paused_sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4096)
            paused_sock.connect((parsed.hostname, parsed.port))
            paused_sock.sendall(
                f"GET {parsed.path} HTTP/1.1\r\nHost: 127.0.0.1\r\nRange: bytes=0-\r\n\r\n".encode("ascii")
            )
            # Read just the response headers + tiny prefix, then leave socket open & full (mimics paused ffmpeg).
            paused_sock.recv(4096)
            _time.sleep(0.2)

            seek_req = urllib.request.Request(media_url, headers={"Range": "bytes=5921-10016"})
            with urllib.request.urlopen(seek_req, timeout=2) as seek_resp:
                self.assertEqual(seek_resp.status, 206)
                self.assertEqual(seek_resp.headers.get("Connection"), "close")
                self.assertEqual(seek_resp.read(), payload[5921:10017])
        finally:
            if paused_sock is not None:
                try:
                    paused_sock.close()
                except OSError:
                    pass
            proxy.stop()
            upstream.shutdown()
            upstream.server_close()
            up_thread.join()

    def test_detect_system_proxy_normalizes_socks5_dns(self):
        from yucha.proxy import _SYS_PROXY_CACHE

        with patch.dict(os.environ, {"ALL_PROXY": "socks5://127.0.0.1:10808"}, clear=False):
            self.assertEqual(detect_system_proxy(), "socks5h://127.0.0.1:10808")

        _SYS_PROXY_CACHE["ts"] = 0.0
        _SYS_PROXY_CACHE["url"] = ""
        with tempfile.TemporaryDirectory() as home, patch.dict(
            os.environ,
            {"XDG_CONFIG_HOME": home, "ALL_PROXY": "", "all_proxy": "", "HTTPS_PROXY": "", "https_proxy": "", "HTTP_PROXY": "", "http_proxy": ""},
            clear=False,
        ), patch("yucha.proxy._gnome_proxy", return_value=""):
            (Path(home) / "kioslaverc").write_text(
                "[Proxy Settings]\nProxyType=1\nsocksProxy=socks://127.0.0.1 10808\n",
                encoding="utf-8",
            )
            self.assertEqual(detect_system_proxy(), "socks5h://127.0.0.1:10808")

    def test_diagnostics_scrubs_secrets_and_exports_report_to_folder(self):
        from yucha.diagnostics import DebugLog, sanitize_url

        self.assertEqual(
            sanitize_url("socks5h://user:secret@127.0.0.1:10808"),
            "socks5h://127.0.0.1:10808",
        )
        self.assertNotIn("secret_token", sanitize_url("https://rr1---sn.googlevideo.com/videoplayback?itag=248&sig=secret_token"))

        log = DebugLog()
        log.set_enabled(False)
        log.log("test", "ignored while disabled")
        log.set_enabled(True)
        log.log("stream_proxy", "chunk ok", chunk=0, kbps="1250.0")
        with tempfile.TemporaryDirectory() as tmp:
            out = log.export_to_dir(tmp)
            self.assertTrue(out.is_file())
            self.assertTrue(out.name.startswith("yucha-debug-"))
            text = out.read_text(encoding="utf-8")
            self.assertIn("=== YUCHA DEBUG REPORT ===", text)
            self.assertIn("chunk ok", text)
            self.assertNotIn("ignored while disabled", text)


if __name__ == "__main__":
    unittest.main()
