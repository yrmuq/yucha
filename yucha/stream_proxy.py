# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
"""Local HTTP Range-prefetching proxy and YouTube resolver endpoint for libmpv."""

import atexit
import json
import secrets
import sys
import threading
import time
import urllib.error
import urllib.request
from collections import OrderedDict
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlsplit

try:
    from curl_cffi import CurlOpt
    from curl_cffi.requests import Session as CurlSession
except ImportError:
    CurlOpt = None
    CurlSession = None


CHUNK_SIZE = 1024 * 1024  # 1 MiB per HTTP Range request
PREFETCH_CHUNKS = 4
MAX_CACHED_CHUNKS = 24
MAX_TOKENS = 256
PROBE_MIN_SIZE = 512 * 1024


def _curl_kwargs(proxy_url, headers, timeout):
    kwargs = {
        "headers": headers or {},
        "timeout": timeout,
        "allow_redirects": True,
    }
    if proxy_url:
        kwargs["proxies"] = {"http": proxy_url, "https": proxy_url}
    return kwargs


class _HttpPool(object):
    """Thread-local HTTP client using curl_cffi (HTTP/2 + TLS) with urllib fallback."""

    def __init__(self):
        self._local = threading.local()

    def _session(self):
        session = getattr(self._local, "session", None)
        if session is None and CurlSession is not None:
            opts = {CurlOpt.IPRESOLVE: 1} if CurlOpt is not None and hasattr(CurlOpt, "IPRESOLVE") else None
            try:
                session = CurlSession(impersonate="chrome", curl_options=opts) if opts else CurlSession(impersonate="chrome")
            except TypeError:
                session = CurlSession(impersonate="chrome")
            self._local.session = session
        return session

    def fetch_range(self, url, headers, start, end, proxy_url="", timeout=12.0):
        req_headers = dict(headers or {})
        req_headers["Range"] = f"bytes={start}-{end}"
        session = self._session()
        if session is not None:
            resp = session.get(url, **_curl_kwargs(proxy_url, req_headers, timeout))
            if resp.status_code in (200, 206):
                return resp.status_code, dict(resp.headers), resp.content
            raise RuntimeError(f"HTTP {resp.status_code}")

        handlers = []
        if proxy_url:
            handlers.append(urllib.request.ProxyHandler({"http": proxy_url, "https": proxy_url}))
        opener = urllib.request.build_opener(*handlers)
        request = urllib.request.Request(url, headers=req_headers)
        with opener.open(request, timeout=timeout) as resp:
            return resp.status, dict(resp.headers), resp.read()

    def probe(self, url, headers, proxy_url="", timeout=8.0):
        req_headers = dict(headers or {})
        req_headers["Range"] = "bytes=0-0"
        session = self._session()
        if session is not None:
            resp = session.get(url, **_curl_kwargs(proxy_url, req_headers, timeout))
            resp_headers = {k.lower(): v for k, v in resp.headers.items()}
            total = _parse_total_length(resp.status_code, resp_headers)
            content_type = resp_headers.get("content-type", "application/octet-stream")
            return resp.status_code, total, content_type, resp.content

        handlers = []
        if proxy_url:
            handlers.append(urllib.request.ProxyHandler({"http": proxy_url, "https": proxy_url}))
        opener = urllib.request.build_opener(*handlers)
        request = urllib.request.Request(url, headers=req_headers)
        with opener.open(request, timeout=timeout) as resp:
            resp_headers = {k.lower(): v for k, v in resp.headers.items()}
            total = _parse_total_length(resp.status, resp_headers)
            content_type = resp_headers.get("content-type", "application/octet-stream")
            return resp.status, total, content_type, resp.read()

    def open_stream(self, url, headers, range_header=None, proxy_url="", timeout=15.0):
        req_headers = dict(headers or {})
        if range_header:
            req_headers["Range"] = range_header
        session = self._session()
        if session is not None:
            resp = session.get(url, stream=True, **_curl_kwargs(proxy_url, req_headers, timeout))
            resp_headers = {k.lower(): v for k, v in resp.headers.items()}
            return resp.status_code, resp_headers, resp.iter_content(chunk_size=65536), resp.close
        handlers = []
        if proxy_url:
            handlers.append(urllib.request.ProxyHandler({"http": proxy_url, "https": proxy_url}))
        opener = urllib.request.build_opener(*handlers)
        request = urllib.request.Request(url, headers=req_headers)
        resp = opener.open(request, timeout=timeout)
        resp_headers = {k.lower(): v for k, v in resp.headers.items()}

        def chunks():
            while True:
                block = resp.read(65536)
                if not block:
                    break
                yield block

        return resp.status, resp_headers, chunks(), resp.close


def _parse_total_length(status_code, headers):
    content_range = headers.get("content-range") or ""
    if status_code == 206 and "/" in content_range:
        tail = content_range.rsplit("/", 1)[-1].strip()
        if tail.isdigit():
            return int(tail)
    length = headers.get("content-length") or ""
    if status_code == 200 and str(length).isdigit():
        return int(length)
    return None


def _parse_range_header(header, total):
    if not header or not header.lower().startswith("bytes="):
        return 0, total - 1
    spec = header.split("=", 1)[1].split(",", 1)[0].strip()
    start_s, end_s = spec.split("-", 1)
    if not start_s:
        suffix = int(end_s)
        start = max(0, total - suffix)
        return start, total - 1
    start = int(start_s)
    end = int(end_s) if end_s else total - 1
    return max(0, start), min(total - 1, end)


class _StreamEntry(object):
    def __init__(self, url, headers, http_pool, executor, proxy_getter):
        self.url = url
        self.headers = dict(headers or {})
        self.http = http_pool
        self.executor = executor
        self.proxy_getter = proxy_getter
        self.lock = threading.Lock()
        self.probed = False
        self.total_size = None
        self.content_type = "application/octet-stream"
        self.chunks = OrderedDict()
        self.in_flight = {}

    def ensure_probed(self):
        with self.lock:
            if self.probed:
                return self.total_size, self.content_type
        proxy_url = self.proxy_getter()
        status, total, ctype, first_byte = self.http.probe(self.url, self.headers, proxy_url=proxy_url)
        with self.lock:
            if not self.probed:
                self.probed = True
                self.total_size = total
                self.content_type = ctype or "application/octet-stream"
                if status == 200 and total is not None and len(first_byte) == total and total <= CHUNK_SIZE:
                    self.chunks[0] = first_byte
            return self.total_size, self.content_type

    def get_chunk(self, index):
        total = self.total_size
        if total is None:
            raise RuntimeError("Unknown stream length")
        start = index * CHUNK_SIZE
        if start >= total:
            return b""
        end = min(total - 1, start + CHUNK_SIZE - 1)
        with self.lock:
            cached = self.chunks.get(index)
            if cached is not None:
                self.chunks.move_to_end(index)
                self._schedule_ahead_locked(index + 1)
                return cached
            fut = self._ensure_chunk_locked(index, start, end)
            self._schedule_ahead_locked(index + 1)
        data = fut.result()
        return data

    def _schedule_ahead_locked(self, start_index):
        if self.total_size is None:
            return
        max_index = (self.total_size - 1) // CHUNK_SIZE
        for idx in range(start_index, min(max_index + 1, start_index + PREFETCH_CHUNKS)):
            if idx not in self.chunks and idx not in self.in_flight:
                c_start = idx * CHUNK_SIZE
                c_end = min(self.total_size - 1, c_start + CHUNK_SIZE - 1)
                self._ensure_chunk_locked(idx, c_start, c_end)

    def _ensure_chunk_locked(self, index, start, end):
        fut = self.in_flight.get(index)
        if fut is not None:
            return fut
        fut = self.executor.submit(self._fetch_chunk, index, start, end)
        self.in_flight[index] = fut
        return fut

    def _fetch_chunk(self, index, start, end):
        proxy_url = self.proxy_getter()
        last_exc = None
        for attempt in range(3):
            try:
                status, _hdrs, data = self.http.fetch_range(
                    self.url, self.headers, start, end, proxy_url=proxy_url
                )
                if status == 200 and start > 0:
                    data = data[start : end + 1]
                with self.lock:
                    self.in_flight.pop(index, None)
                    self.chunks[index] = data
                    self.chunks.move_to_end(index)
                    while len(self.chunks) > MAX_CACHED_CHUNKS:
                        self.chunks.popitem(last=False)
                return data
            except Exception as exc:
                last_exc = exc
                if attempt < 2:
                    time.sleep(0.2 * (attempt + 1))
        with self.lock:
            self.in_flight.pop(index, None)
        raise last_exc


class StreamProxyServer(object):
    """Local HTTP server multiplexing chunked Range prefetching and yt-dlp resolution."""

    def __init__(self, proxy_getter=None, resolver=None):
        self._proxy_getter = proxy_getter or (lambda: "")
        self._resolver = resolver
        self._http = _HttpPool()
        self._executor = ThreadPoolExecutor(max_workers=6, thread_name_prefix="yucha-range")
        self._lock = threading.Lock()
        self._entries = OrderedDict()
        self._url_tokens = {}
        self._server = None
        self._thread = None
        self.port = 0
        atexit.register(self.stop)

    def set_resolver(self, resolver):
        self._resolver = resolver

    def set_proxy_getter(self, proxy_getter):
        self._proxy_getter = proxy_getter or (lambda: "")

    def clear_streams(self):
        with self._lock:
            self._entries.clear()
            self._url_tokens.clear()

    def start(self):
        if self._server is not None:
            return self.port
        owner = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def do_HEAD(self):
                owner._handle_media(self, head_only=True)

            def do_GET(self):
                if self.path.startswith("/resolve"):
                    owner._handle_resolve(self)
                elif self.path.startswith("/s/"):
                    owner._handle_media(self, head_only=False)
                else:
                    self.send_error(404)

        class Server(ThreadingHTTPServer):
            daemon_threads = True
            allow_reuse_address = True

        self._server = Server(("127.0.0.1", 0), Handler)
        self.port = int(self._server.server_port)
        self._thread = threading.Thread(
            target=self._server.serve_forever, name="yucha-stream-proxy", daemon=True
        )
        self._thread.start()
        return self.port

    def register(self, url, headers=None):
        if self._server is None:
            self.start()
        key = (url, tuple(sorted((headers or {}).items())))
        with self._lock:
            token = self._url_tokens.get(key)
            if token and token in self._entries:
                self._entries.move_to_end(token)
                return f"http://127.0.0.1:{self.port}/s/{token}"
            token = secrets.token_hex(12)
            self._entries[token] = _StreamEntry(
                url, headers, self._http, self._executor, self._proxy_getter
            )
            self._url_tokens[key] = token
            while len(self._entries) > MAX_TOKENS:
                old_token, _ = self._entries.popitem(last=False)
                for k, v in list(self._url_tokens.items()):
                    if v == old_token:
                        self._url_tokens.pop(k, None)
        return f"http://127.0.0.1:{self.port}/s/{token}"

    def _entry_for(self, path):
        token = path.split("/s/", 1)[1].split("?", 1)[0].strip("/")
        with self._lock:
            return self._entries.get(token)

    def _handle_resolve(self, handler):
        resolver = self._resolver
        if resolver is None:
            handler.send_response(204)
            handler.send_header("Content-Length", "0")
            handler.end_headers()
            return
        query = parse_qs(urlsplit(handler.path).query)
        target_url = (query.get("url") or [""])[0]
        if not target_url:
            handler.send_error(400)
            return
        payload = resolver.resolve_payload(target_url)
        if not payload:
            handler.send_response(204)
            handler.send_header("Content-Length", "0")
            handler.end_headers()
            return
        body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
        handler.send_response(200)
        handler.send_header("Content-Type", "application/json; charset=utf-8")
        handler.send_header("Content-Length", str(len(body)))
        handler.end_headers()
        try:
            handler.wfile.write(body)
        except OSError:
            pass

    def _handle_media(self, handler, head_only):
        entry = self._entry_for(handler.path)
        if entry is None:
            handler.send_error(404)
            return
        range_header = handler.headers.get("Range")
        try:
            total, ctype = entry.ensure_probed()
        except Exception:
            total, ctype = None, "application/octet-stream"

        if total is None or total <= PROBE_MIN_SIZE:
            self._stream_direct(handler, entry, range_header, head_only)
            return

        try:
            start, end = _parse_range_header(range_header, total)
        except ValueError:
            handler.send_error(416)
            return
        if start >= total or start > end:
            handler.send_response(416)
            handler.send_header("Content-Range", f"bytes */{total}")
            handler.send_header("Content-Length", "0")
            handler.end_headers()
            return

        length = end - start + 1
        if range_header:
            handler.send_response(206)
            handler.send_header("Content-Range", f"bytes {start}-{end}/{total}")
        else:
            handler.send_response(200)
        handler.send_header("Accept-Ranges", "bytes")
        handler.send_header("Content-Type", ctype)
        handler.send_header("Content-Length", str(length))
        handler.end_headers()
        if head_only:
            return

        pos = start
        try:
            while pos <= end:
                chunk_idx = pos // CHUNK_SIZE
                chunk = entry.get_chunk(chunk_idx)
                if not chunk:
                    break
                offset = pos - chunk_idx * CHUNK_SIZE
                take = min(len(chunk) - offset, end - pos + 1)
                if take <= 0:
                    break
                handler.wfile.write(chunk[offset : offset + take])
                pos += take
        except (BrokenPipeError, ConnectionResetError, OSError):
            pass
        except Exception:
            pass

    def _stream_direct(self, handler, entry, range_header, head_only):
        proxy_url = entry.proxy_getter()
        close_fn = None
        try:
            status, hdrs, iterator, close_fn = self._http.open_stream(
                entry.url, entry.headers, range_header=range_header, proxy_url=proxy_url
            )
            handler.send_response(status)
            for key in ("content-type", "content-length", "content-range", "accept-ranges"):
                if key in hdrs:
                    handler.send_header(key.title(), hdrs[key])
            handler.end_headers()
            if head_only:
                return
            for block in iterator:
                if block:
                    handler.wfile.write(block)
        except (BrokenPipeError, ConnectionResetError, OSError):
            pass
        except Exception as exc:
            print(f"stream_proxy error: {exc}", file=sys.stderr)
            try:
                handler.send_error(502)
            except OSError:
                pass
        finally:
            if close_fn is not None:
                try:
                    close_fn()
                except Exception:
                    pass

    def stop(self):
        server, self._server = self._server, None
        if server is not None:
            try:
                server.shutdown()
                server.server_close()
            except Exception:
                pass
        self.clear_streams()
        try:
            self._executor.shutdown(wait=False, cancel_futures=True)
        except Exception:
            pass
