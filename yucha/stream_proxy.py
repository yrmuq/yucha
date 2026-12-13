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


CHUNK_SIZE = 2 * 1024 * 1024  # 2 MiB per HTTP Range slice
PREFETCH_CHUNKS = 14          # 28 MiB lookahead window
MAX_CACHED_CHUNKS = 48        # up to 96 MiB LRU RAM ring buffer per stream
MAX_WORKERS = 12
STREAM_BLOCK_SIZE = 32 * 1024
MAX_TOKENS = 256
PROBE_MIN_SIZE = 512 * 1024


def _header_value(headers, target):
    low = target.lower()
    for key, val in (headers or {}).items():
        if str(key).lower() == low:
            return str(val)
    return ""


def _wants_chrome_impersonate(headers):
    ua = _header_value(headers, "user-agent")
    if not ua:
        return True
    lower = ua.lower()
    return "chrome/" in lower or "mozilla/" in lower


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


def _curl_options(proxy_url):
    if CurlOpt is None:
        return None
    opts = {}
    if not proxy_url and hasattr(CurlOpt, "IPRESOLVE"):
        opts[CurlOpt.IPRESOLVE] = 1
    if hasattr(CurlOpt, "CONNECTTIMEOUT"):
        opts[CurlOpt.CONNECTTIMEOUT] = 5
    if hasattr(CurlOpt, "LOW_SPEED_LIMIT"):
        opts[CurlOpt.LOW_SPEED_LIMIT] = 24576
    if hasattr(CurlOpt, "LOW_SPEED_TIME"):
        opts[CurlOpt.LOW_SPEED_TIME] = 4
    return opts or None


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
    """Thread-local HTTP client using curl_cffi with stall eviction and urllib fallback."""

    def __init__(self):
        self._local = threading.local()

    def _session(self, use_chrome, proxy_url):
        if CurlSession is None:
            return None
        key = ("chrome" if use_chrome else "plain", bool(proxy_url))
        sessions = getattr(self._local, "sessions", None)
        if sessions is None:
            sessions = {}
            self._local.sessions = sessions
        session = sessions.get(key)
        if session is None:
            opts = _curl_options(proxy_url)
            kwargs = {"impersonate": "chrome"} if use_chrome else {}
            try:
                if opts:
                    session = CurlSession(curl_options=opts, **kwargs)
                else:
                    session = CurlSession(**kwargs)
            except TypeError:
                session = CurlSession(**kwargs)
            sessions[key] = session
        return session

    def reset_session(self):
        sessions = getattr(self._local, "sessions", None)
        if not sessions:
            return
        for session in list(sessions.values()):
            try:
                session.close()
            except Exception:
                pass
        sessions.clear()

    def open_stream(self, url, headers, range_header=None, proxy_url="", timeout=12.0):
        req_headers = dict(headers or {})
        if range_header:
            req_headers["Range"] = range_header
        use_chrome = _wants_chrome_impersonate(req_headers)
        session = self._session(use_chrome, proxy_url)
        if session is not None:
            try:
                resp = session.get(url, stream=True, **_curl_kwargs(proxy_url, req_headers, timeout))
                resp_headers = {k.lower(): v for k, v in resp.headers.items()}
                return (
                    resp.status_code,
                    resp_headers,
                    resp.iter_content(chunk_size=STREAM_BLOCK_SIZE),
                    resp.close,
                )
            except Exception:
                self.reset_session()
                raise

        handlers = []
        if proxy_url:
            handlers.append(urllib.request.ProxyHandler({"http": proxy_url, "https": proxy_url}))
        opener = urllib.request.build_opener(*handlers)
        request = urllib.request.Request(url, headers=req_headers)
        resp = opener.open(request, timeout=timeout)
        resp_headers = {k.lower(): v for k, v in resp.headers.items()}

        def chunks():
            while True:
                block = resp.read(STREAM_BLOCK_SIZE)
                if not block:
                    break
                yield block

        return resp.status, resp_headers, chunks(), resp.close


class _ChunkState(object):
    """Progressive chunk buffer streaming bytes immediately as they arrive."""

    def __init__(self, index):
        self.index = index
        self.cond = threading.Condition()
        self.buf = bytearray()
        self.done = False
        self.error = None


class _StreamEntry(object):
    def __init__(self, url, headers, http_pool, executor, proxy_getter):
        self.url = url
        self.headers = dict(headers or {})
        self.http = http_pool
        self.executor = executor
        self.proxy_getter = proxy_getter
        self.lock = threading.Lock()
        self.meta_ready = threading.Event()
        self.probed = False
        self.range_supported = True
        self.total_size = None
        self.content_type = "application/octet-stream"
        self.chunks = OrderedDict()
        self.active = {}
        self.cursor = 0

    def ensure_opened(self):
        with self.lock:
            if self.probed:
                return self.total_size, self.content_type, self.range_supported
            self._ensure_chunk_locked(0, 0, CHUNK_SIZE - 1)
            self._schedule_ahead_locked(1)
        self.meta_ready.wait(timeout=12.0)
        with self.lock:
            return self.total_size, self.content_type, self.range_supported

    def prewarm(self, count=2):
        with self.lock:
            if not self.probed:
                self._ensure_chunk_locked(0, 0, CHUNK_SIZE - 1)
                for idx in range(1, max(1, count)):
                    c_start = idx * CHUNK_SIZE
                    self._ensure_chunk_locked(idx, c_start, c_start + CHUNK_SIZE - 1)
                return
            if self.range_supported and self.total_size is not None:
                self._schedule_ahead_locked(0, limit=count)

    def iter_range(self, start, end):
        pos = start
        while pos <= end:
            chunk_idx = pos // CHUNK_SIZE
            offset = pos - chunk_idx * CHUNK_SIZE
            with self.lock:
                self.cursor = chunk_idx
                cached = self.chunks.get(chunk_idx)
                if cached is not None:
                    self.chunks.move_to_end(chunk_idx)
                    self._schedule_ahead_locked(chunk_idx + 1)
                    take = min(len(cached) - offset, end - pos + 1)
                    if take <= 0:
                        return
                    yield cached[offset : offset + take]
                    pos += take
                    continue
                total = self.total_size
                c_start = chunk_idx * CHUNK_SIZE
                if total is not None and c_start >= total:
                    return
                c_end = (min(total - 1, c_start + CHUNK_SIZE - 1) if total is not None
                         else c_start + CHUNK_SIZE - 1)
                state = self._ensure_chunk_locked(chunk_idx, c_start, c_end)
                self._schedule_ahead_locked(chunk_idx + 1)

            while True:
                with state.cond:
                    avail = len(state.buf)
                    if avail > offset:
                        take = min(avail - offset, end - pos + 1)
                        piece = bytes(state.buf[offset : offset + take])
                        break
                    if state.error is not None:
                        raise state.error
                    if state.done:
                        return
                    state.cond.wait(timeout=5.0)
            yield piece
            offset += take
            pos += take

    def _schedule_ahead_locked(self, start_index, limit=PREFETCH_CHUNKS):
        total = self.total_size
        if not self.range_supported:
            return
        max_index = ((total - 1) // CHUNK_SIZE) if total is not None else (start_index + limit - 1)
        for idx in range(start_index, min(max_index + 1, start_index + limit)):
            if idx not in self.chunks and idx not in self.active:
                c_start = idx * CHUNK_SIZE
                c_end = (min(total - 1, c_start + CHUNK_SIZE - 1) if total is not None
                         else c_start + CHUNK_SIZE - 1)
                self._ensure_chunk_locked(idx, c_start, c_end)

    def _ensure_chunk_locked(self, index, start, end):
        state = self.active.get(index)
        if state is not None:
            return state
        state = _ChunkState(index)
        self.active[index] = state
        self.executor.submit(self._fetch_chunk, index, start, end, state)
        return state

    def _set_meta(self, total, ctype, range_supported):
        with self.lock:
            if not self.probed:
                self.probed = True
                self.total_size = total
                self.content_type = ctype or "application/octet-stream"
                self.range_supported = bool(range_supported)
                self.meta_ready.set()

    def _fetch_chunk(self, index, start, end, state):
        proxy_url = self.proxy_getter()
        last_exc = None
        for attempt in range(4):
            with self.lock:
                # Abort prefetch of obsolete chunks after a far seek.
                if index > 0 and index + 4 < self.cursor:
                    self.active.pop(index, None)
                    with state.cond:
                        state.done = True
                        state.cond.notify_all()
                    return
                total = self.total_size
            if total is not None and start >= total:
                self._finish_chunk(index, state, b"")
                return
            eff_end = min(total - 1, end) if total is not None else end
            cur_offset = len(state.buf)
            req_start = start + cur_offset
            if req_start > eff_end:
                self._finish_chunk(index, state, bytes(state.buf))
                return

            close_fn = None
            try:
                status, hdrs, iterator, close_fn = self.http.open_stream(
                    self.url,
                    self.headers,
                    range_header=f"bytes={req_start}-{eff_end}",
                    proxy_url=proxy_url,
                    timeout=10.0,
                )
                if status not in (200, 206):
                    raise RuntimeError(f"HTTP {status}")
                parsed_total = _parse_total_length(status, hdrs)
                ctype = hdrs.get("content-type", "application/octet-stream")
                if status == 200 and (parsed_total is None or parsed_total > CHUNK_SIZE):
                    self._set_meta(parsed_total, ctype, False)
                    self._fail_chunk(index, state, RuntimeError("Range not supported"))
                    return
                if index == 0 and status == 206:
                    self._set_meta(parsed_total, ctype, parsed_total is not None and parsed_total > PROBE_MIN_SIZE)
                elif index == 0 and status == 200:
                    self._set_meta(parsed_total, ctype, False)
                    if parsed_total is None or parsed_total <= PROBE_MIN_SIZE:
                        self._fail_chunk(index, state, RuntimeError("Small stream"))
                        return

                expected = (eff_end - req_start + 1) if status == 206 else (
                    (parsed_total - req_start) if parsed_total is not None else (eff_end - start + 1)
                )
                skip = req_start if status == 200 else 0
                written_this_try = 0
                for block in iterator:
                    if not block:
                        continue
                    if skip > 0:
                        if len(block) <= skip:
                            skip -= len(block)
                            continue
                        block = block[skip:]
                        skip = 0
                    need = max(0, (eff_end - start + 1) - len(state.buf))
                    if need <= 0:
                        break
                    if len(block) > need:
                        block = block[:need]
                    with state.cond:
                        state.buf.extend(block)
                        state.cond.notify_all()
                    written_this_try += len(block)
                    if len(state.buf) >= (eff_end - start + 1):
                        break

                full_target = (eff_end - start + 1)
                if len(state.buf) >= full_target or (expected > 0 and written_this_try >= expected):
                    self._finish_chunk(index, state, bytes(state.buf[:full_target]))
                    return
                raise RuntimeError("Truncated chunk read")
            except Exception as exc:
                last_exc = exc
                self.http.reset_session()
                if attempt < 3:
                    time.sleep(0.15 * (attempt + 1))
            finally:
                if close_fn is not None:
                    try:
                        close_fn()
                    except Exception:
                        pass

        if index == 0 and not self.probed:
            self._set_meta(None, "application/octet-stream", False)
        self._fail_chunk(index, state, last_exc or RuntimeError("Chunk download failed"))

    def _finish_chunk(self, index, state, data):
        with self.lock:
            self.active.pop(index, None)
            self.chunks[index] = data
            self.chunks.move_to_end(index)
            while len(self.chunks) > MAX_CACHED_CHUNKS:
                self.chunks.popitem(last=False)
        with state.cond:
            state.done = True
            state.cond.notify_all()

    def _fail_chunk(self, index, state, exc):
        with self.lock:
            self.active.pop(index, None)
        with state.cond:
            state.error = exc
            state.done = True
            state.cond.notify_all()


class StreamProxyServer(object):
    """Local HTTP server multiplexing chunked Range prefetching and yt-dlp resolution."""

    def __init__(self, proxy_getter=None, resolver=None):
        self._proxy_getter = proxy_getter or (lambda: "")
        self._resolver = resolver
        self._http = _HttpPool()
        self._executor = ThreadPoolExecutor(max_workers=MAX_WORKERS, thread_name_prefix="yucha-range")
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

    def prewarm_urls(self, proxy_urls, chunks=2):
        for proxy_url in proxy_urls or ():
            if "/s/" not in str(proxy_url):
                continue
            entry = self._entry_for(str(proxy_url))
            if entry is not None:
                entry.prewarm(count=chunks)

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
            total, ctype, range_ok = entry.ensure_opened()
        except Exception:
            total, ctype, range_ok = None, "application/octet-stream", False

        if not range_ok or total is None or total <= PROBE_MIN_SIZE:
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

        try:
            for block in entry.iter_range(start, end):
                handler.wfile.write(block)
        except (BrokenPipeError, ConnectionResetError, OSError):
            pass
        except Exception as exc:
            print(f"stream_proxy error: {exc}", file=sys.stderr)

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
