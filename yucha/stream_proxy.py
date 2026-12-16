# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
"""Local HTTP Range-prefetching proxy and YouTube resolver endpoint for libmpv."""

import atexit
import itertools
import json
import queue
import secrets
import sys
import threading
import time
import urllib.error
import urllib.request
from collections import OrderedDict
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlsplit

from yucha.diagnostics import diag, sanitize_url

try:
    from curl_cffi import CurlOpt
    from curl_cffi.requests import Session as CurlSession
except ImportError:
    CurlOpt = None
    CurlSession = None


CHUNK_SIZE = 1024 * 1024          # 1 MiB per HTTP Range slice
PREFETCH_CHUNKS = 8               # up to 8 MiB lookahead window in proxy RAM (+ mpv demuxer cache)
MAX_CONCURRENT_PER_STREAM = 3     # cap active connections per stream so chunk N isn't starved
MAX_CACHED_CHUNKS = 64            # up to 64 MiB LRU RAM ring buffer per stream
MAX_WORKERS = 6
STREAM_BLOCK_SIZE = 32 * 1024
MAX_TOKENS = 256
PROBE_MIN_SIZE = 512 * 1024
TAIL_PROBE_LIMIT = 256 * 1024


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
    if proxy_url:
        opts[CurlOpt.NOPROXY] = ""
    if not proxy_url and hasattr(CurlOpt, "IPRESOLVE"):
        opts[CurlOpt.IPRESOLVE] = 1
    if hasattr(CurlOpt, "CONNECTTIMEOUT"):
        opts[CurlOpt.CONNECTTIMEOUT] = 6
    if hasattr(CurlOpt, "LOW_SPEED_LIMIT"):
        opts[CurlOpt.LOW_SPEED_LIMIT] = 8192
    if hasattr(CurlOpt, "LOW_SPEED_TIME"):
        opts[CurlOpt.LOW_SPEED_TIME] = 5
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


class _PriorityPool(object):
    """Fixed-size worker pool servicing urgent playback chunks ahead of distant prefetch."""

    def __init__(self, max_workers=MAX_WORKERS):
        self._queue = queue.PriorityQueue()
        self._seq = itertools.count()
        self._closed = False
        self._workers = []
        for idx in range(max_workers):
            thread = threading.Thread(
                target=self._loop, name=f"yucha-range-{idx}", daemon=True
            )
            thread.start()
            self._workers.append(thread)

    def submit(self, priority, fn):
        if self._closed:
            return
        self._queue.put((int(priority), next(self._seq), fn))

    def _loop(self):
        while True:
            item = self._queue.get()
            try:
                _prio, _seq, fn = item
                if fn is None:
                    return
                try:
                    fn()
                except Exception:
                    pass
            finally:
                self._queue.task_done()

    def shutdown(self):
        if self._closed:
            return
        self._closed = True
        for _ in self._workers:
            self._queue.put((-1, next(self._seq), None))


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

    def open_stream(self, url, headers, range_header=None, proxy_url="", timeout=90.0):
        if proxy_url is None:
            raise ConnectionError("Proxy unavailable")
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
                    resp.iter_content(),
                    resp.close,
                )
            except Exception:
                self.reset_session()
                raise

        if proxy_url:
            raise ConnectionError("Proxy transport unavailable")
        opener = urllib.request.build_opener()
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

    def __init__(self, index, start, end):
        self.index = index
        self.start = start
        self.end = end
        self.cond = threading.Condition()
        self.buf = bytearray()
        self.waiters = 0
        self.started = False
        self.aborted = False
        self.done = False
        self.error = None


class _StreamEntry(object):
    def __init__(self, url, headers, http_pool, pool, proxy_getter):
        self.url = url
        self.headers = dict(headers or {})
        self.http = http_pool
        self.pool = pool
        self.proxy_getter = proxy_getter
        self.lock = threading.Lock()
        self.meta_ready = threading.Event()
        self.probed = False
        self.range_supported = True
        self.total_size = None
        self.content_type = "application/octet-stream"
        self.chunks = OrderedDict()
        self.states = {}
        self.running = set()
        self.cursor = 0
        self._opened_at = 0.0

    def ensure_opened(self):
        with self.lock:
            if self.probed:
                return self.total_size, self.content_type, self.range_supported
            self._opened_at = time.monotonic()
            self._ensure_chunk_locked(0, 0, CHUNK_SIZE - 1, urgent=True)
            self._schedule_ahead_locked(1)
        self.meta_ready.wait(timeout=12.0)
        with self.lock:
            diag.log(
                "stream_proxy",
                "opened stream",
                host=sanitize_url(self.url),
                total=self.total_size,
                range_ok=self.range_supported,
                ctype=self.content_type,
                open_ms=int((time.monotonic() - (self._opened_at or time.monotonic())) * 1000),
            )
            return self.total_size, self.content_type, self.range_supported

    def prewarm(self, count=2):
        with self.lock:
            if not self.probed:
                self._ensure_chunk_locked(0, 0, CHUNK_SIZE - 1, urgent=False)
                for idx in range(1, max(1, count)):
                    c_start = idx * CHUNK_SIZE
                    self._ensure_chunk_locked(idx, c_start, c_start + CHUNK_SIZE - 1, urgent=False)
                return
            if self.range_supported and self.total_size is not None:
                self._schedule_ahead_locked(0, limit=count)

    def iter_range(self, start, end):
        pos = start
        while pos <= end:
            chunk_idx = pos // CHUNK_SIZE
            offset = pos - chunk_idx * CHUNK_SIZE
            state = None
            cached_piece = None
            with self.lock:
                self.cursor = chunk_idx
                cached = self.chunks.get(chunk_idx)
                if cached is not None:
                    self.chunks.move_to_end(chunk_idx)
                    self._schedule_ahead_locked(chunk_idx + 1)
                    take = min(len(cached) - offset, end - pos + 1)
                    if take <= 0:
                        return
                    cached_piece = cached[offset : offset + take]
                else:
                    total = self.total_size
                    c_start = chunk_idx * CHUNK_SIZE
                    if total is not None and c_start >= total:
                        return
                    c_end = (min(total - 1, c_start + CHUNK_SIZE - 1) if total is not None
                             else c_start + CHUNK_SIZE - 1)
                    state = self._ensure_chunk_locked(chunk_idx, c_start, c_end, urgent=True)
                    state.waiters += 1
                    self._schedule_ahead_locked(chunk_idx + 1)
            if cached_piece is not None:
                step = STREAM_BLOCK_SIZE * 2
                for off in range(0, len(cached_piece), step):
                    yield cached_piece[off : off + step]
                pos += len(cached_piece)
                continue

            try:
                while True:
                    with state.cond:
                        avail = len(state.buf)
                        if avail > offset:
                            take = min(avail - offset, end - pos + 1)
                            piece = bytes(state.buf[offset : offset + take])
                            break
                        if state.error is not None:
                            raise state.error
                        if state.aborted:
                            piece = None
                            break
                        if state.done:
                            return
                        state.cond.wait(timeout=5.0)
                if piece is None:
                    # Rescheduled chunk aborted before our wait: retry loop grabs a fresh state.
                    continue
                yield piece
                offset += take
                pos += take
            finally:
                with self.lock:
                    state.waiters = max(0, state.waiters - 1)

    def _prefetch_budget_locked(self):
        # Small streams (typically low-bitrate audio) need fewer lookahead slices than large video.
        if self.total_size is not None and self.total_size <= 25 * 1024 * 1024:
            return 4, 2
        return PREFETCH_CHUNKS, MAX_CONCURRENT_PER_STREAM

    def _schedule_ahead_locked(self, start_index, limit=None):
        total = self.total_size
        if not self.range_supported:
            return
        budget, max_conc = self._prefetch_budget_locked()
        window = budget if limit is None else min(limit, budget)
        max_index = ((total - 1) // CHUNK_SIZE) if total is not None else (start_index + window - 1)
        for idx in range(start_index, min(max_index + 1, start_index + window)):
            if idx not in self.chunks and idx not in self.states:
                c_start = idx * CHUNK_SIZE
                c_end = (min(total - 1, c_start + CHUNK_SIZE - 1) if total is not None
                         else c_start + CHUNK_SIZE - 1)
                self._queue_state_locked(idx, c_start, c_end)
        self._pump_queue_locked(max_conc)

    def _queue_state_locked(self, index, start, end):
        state = self.states.get(index)
        if state is None:
            state = _ChunkState(index, start, end)
            self.states[index] = state
        return state

    def _ensure_chunk_locked(self, index, start, end, urgent=False):
        state = self._queue_state_locked(index, start, end)
        if urgent and not state.started:
            state.started = True
            self.running.add(index)
            self.pool.submit(0, lambda s=state: self._fetch_chunk(s))
        else:
            _, max_conc = self._prefetch_budget_locked()
            self._pump_queue_locked(max_conc)
        return state

    def _pump_queue_locked(self, max_conc):
        # Drop unstarted distant prefetch tasks behind the active cursor so seeks stay snappy.
        for idx in list(self.states):
            st = self.states[idx]
            if not st.started and st.waiters == 0 and idx > 0 and idx + 2 < self.cursor:
                st.aborted = True
                self.states.pop(idx, None)
        while len(self.running) < max_conc:
            candidates = [
                (abs(idx - self.cursor), idx, st)
                for idx, st in self.states.items()
                if not st.started and not st.aborted
            ]
            if not candidates:
                break
            candidates.sort(key=lambda item: (item[0], item[1]))
            prio, idx, st = candidates[0]
            st.started = True
            self.running.add(idx)
            self.pool.submit(max(1, prio + 1), lambda s=st: self._fetch_chunk(s))

    def _set_meta(self, total, ctype, range_supported):
        with self.lock:
            if not self.probed:
                self.probed = True
                self.total_size = total
                self.content_type = ctype or "application/octet-stream"
                self.range_supported = bool(range_supported)
                self.meta_ready.set()

    def _is_obsolete_prefetch(self, state):
        with self.lock:
            return state.waiters == 0 and state.index > 0 and state.index + 2 < self.cursor

    def _fetch_chunk(self, state):
        index, start, end = state.index, state.start, state.end
        proxy_url = self.proxy_getter()
        last_exc = None
        try:
            for attempt in range(4):
                if self._is_obsolete_prefetch(state):
                    self._abort_chunk(state)
                    return
                with self.lock:
                    total = self.total_size
                if total is not None and start >= total:
                    self._finish_chunk(state, b"")
                    return
                eff_end = min(total - 1, end) if total is not None else end
                cur_offset = len(state.buf)
                req_start = start + cur_offset
                if req_start > eff_end:
                    self._finish_chunk(state, bytes(state.buf))
                    return

                close_fn = None
                t0 = time.monotonic()
                try:
                    status, hdrs, iterator, close_fn = self.http.open_stream(
                        self.url,
                        self.headers,
                        range_header=f"bytes={req_start}-{eff_end}",
                        proxy_url=proxy_url,
                        timeout=90.0,
                    )
                    if status not in (200, 206):
                        diag.log("stream_proxy", "chunk bad HTTP", chunk=index, status=status, host=sanitize_url(self.url))
                        raise RuntimeError(f"HTTP {status}")
                    parsed_total = _parse_total_length(status, hdrs)
                    ctype = hdrs.get("content-type", "application/octet-stream")
                    if status == 200 and (parsed_total is None or parsed_total > CHUNK_SIZE):
                        self._set_meta(parsed_total, ctype, False)
                        self._fail_chunk(state, RuntimeError("Range not supported"))
                        return
                    if index == 0 and status == 206:
                        self._set_meta(parsed_total, ctype, parsed_total is not None and parsed_total > PROBE_MIN_SIZE)
                    elif index == 0 and status == 200:
                        self._set_meta(parsed_total, ctype, False)
                        if parsed_total is None or parsed_total <= PROBE_MIN_SIZE:
                            self._fail_chunk(state, RuntimeError("Small stream"))
                            return

                    expected = (eff_end - req_start + 1) if status == 206 else (
                        (parsed_total - req_start) if parsed_total is not None else (eff_end - start + 1)
                    )
                    skip = req_start if status == 200 else 0
                    written_this_try = 0
                    for block in iterator:
                        if not block:
                            continue
                        if self._is_obsolete_prefetch(state):
                            diag.log("stream_proxy", "abort obsolete prefetch", chunk=index, cursor=self.cursor)
                            self._abort_chunk(state)
                            return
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
                        dt = max(0.001, time.monotonic() - t0)
                        kbps = (written_this_try / 1024.0) / dt
                        diag.log(
                            "stream_proxy",
                            "chunk ok",
                            chunk=index,
                            bytes=len(state.buf),
                            dt_ms=int(dt * 1000),
                            kbps=f"{kbps:.1f}",
                            attempt=attempt + 1,
                            via=sanitize_url(proxy_url) or "direct",
                            host=sanitize_url(self.url),
                        )
                        self._finish_chunk(state, bytes(state.buf[:full_target]))
                        return
                    raise RuntimeError("Truncated chunk read")
                except Exception as exc:
                    last_exc = exc
                    diag.log(
                        "stream_proxy",
                        "chunk error",
                        chunk=index,
                        attempt=attempt + 1,
                        offset=len(state.buf),
                        dt_ms=int((time.monotonic() - t0) * 1000),
                        err=exc,
                        via=sanitize_url(proxy_url) or "direct",
                        host=sanitize_url(self.url),
                    )
                    self.http.reset_session()
                    if self._is_obsolete_prefetch(state):
                        self._abort_chunk(state)
                        return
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
            self._fail_chunk(state, last_exc or RuntimeError("Chunk download failed"))
        finally:
            with self.lock:
                self.running.discard(index)
                _, max_conc = self._prefetch_budget_locked()
                self._pump_queue_locked(max_conc)

    def _finish_chunk(self, state, data):
        with self.lock:
            self.states.pop(state.index, None)
            self.chunks[state.index] = data
            self.chunks.move_to_end(state.index)
            while len(self.chunks) > MAX_CACHED_CHUNKS:
                self.chunks.popitem(last=False)
        with state.cond:
            state.done = True
            state.cond.notify_all()

    def _abort_chunk(self, state):
        with self.lock:
            if self.states.get(state.index) is state:
                self.states.pop(state.index, None)
        with state.cond:
            state.aborted = True
            state.cond.notify_all()

    def _fail_chunk(self, state, exc):
        with self.lock:
            if self.states.get(state.index) is state:
                self.states.pop(state.index, None)
        with state.cond:
            state.error = exc
            state.done = True
            state.cond.notify_all()


class StreamProxyServer(object):
    """Local HTTP server multiplexing prioritized Range prefetching and yt-dlp resolution."""

    def __init__(self, proxy_getter=None, resolver=None):
        self._proxy_getter = proxy_getter or (lambda: "")
        self._resolver = resolver
        self._http = _HttpPool()
        self._pool = _PriorityPool(max_workers=MAX_WORKERS)
        self._lock = threading.Lock()
        self._entries = OrderedDict()
        self._playing = {}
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
            self._playing.clear()
            self._entries.clear()
            self._url_tokens.clear()

    def debug_snapshot(self):
        lines = []
        with self._lock:
            items = list(self._entries.items())
        route = self._proxy_getter()
        via = "blocked" if route is None else sanitize_url(route) or "direct"
        lines.append(f"stream_proxy port={self.port} active_entries={len(items)} via={via}")
        for index, (_, entry) in enumerate(items[-8:]):
            with entry.lock:
                lines.append(
                    f"stream_entry index={index} probed={entry.probed} range_ok={entry.range_supported} "
                    f"total={entry.total_size} cursor={entry.cursor} cached={len(entry.chunks)} "
                    f"running={sorted(entry.running)} host={sanitize_url(entry.url)}"
                )
        return lines

    def start(self):
        if self._server is not None:
            return self.port
        owner = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *args):
                pass

            def do_HEAD(self):
                if self.path.startswith("/s/"):
                    owner._handle_media(self, head_only=True)
                else:
                    self.send_error(404)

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
            request_queue_size = 64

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
                url, headers, self._http, self._pool, self._proxy_getter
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

    def activate(self, sources):
        # Keep all tracks of the current file, including unopened subtitles.
        # Cached EDLs may outlive the prefetch LRU, so restore missing entries.
        with self._lock:
            playing = {}
            for local, (url, headers) in sources.items():
                token = local.rsplit("/", 1)[-1]
                entry = self._playing.get(token) or self._entries.get(token)
                playing[token] = entry or _StreamEntry(
                    url, headers, self._http, self._pool, self._proxy_getter
                )
            self._playing = playing

    def _entry_for(self, path):
        token = path.split("/s/", 1)[1].split("?", 1)[0].strip("/")
        with self._lock:
            if token in self._entries:
                self._entries.move_to_end(token)
            return self._playing.get(token) or self._entries.get(token)

    def _handle_resolve(self, handler):
        handler.close_connection = True
        resolver = self._resolver
        if resolver is None:
            handler.send_response(204)
            handler.send_header("Connection", "close")
            handler.send_header("Content-Length", "0")
            handler.end_headers()
            return
        query = parse_qs(urlsplit(handler.path).query)
        target_url = (query.get("url") or [""])[0]
        if not target_url:
            handler.send_error(400)
            return
        t0 = time.monotonic()
        payload = resolver.resolve_payload(target_url)
        if payload and hasattr(resolver, "activate"):
            resolver.activate(payload)
        diag.log(
            "stream_proxy",
            "/resolve",
            url=target_url,
            ok=bool(payload),
            abort=bool(payload and payload.get("abort")),
            ms=int((time.monotonic() - t0) * 1000),
        )
        if not payload:
            handler.send_response(204)
            handler.send_header("Connection", "close")
            handler.send_header("Content-Length", "0")
            handler.end_headers()
            return
        body = json.dumps(payload, ensure_ascii=False).encode("utf-8")
        handler.send_response(200)
        handler.send_header("Connection", "close")
        handler.send_header("Content-Type", "application/json; charset=utf-8")
        handler.send_header("Content-Length", str(len(body)))
        handler.end_headers()
        try:
            handler.wfile.write(body)
        except OSError:
            pass

    def _handle_media(self, handler, head_only):
        handler.close_connection = True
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
            handler.send_header("Connection", "close")
            handler.send_header("Content-Range", f"bytes */{total}")
            handler.send_header("Content-Length", "0")
            handler.end_headers()
            return

        # Serve short tail metadata probes (webm Cues / mp4 moov) directly without moving cursor.
        is_tail_probe = (start >= max(0, total - CHUNK_SIZE) and (end - start + 1) <= TAIL_PROBE_LIMIT)
        if is_tail_probe:
            with entry.lock:
                tail_cached = (start // CHUNK_SIZE) in entry.chunks
            if not tail_cached:
                diag.log("stream_proxy", "tail probe direct", range=f"{start}-{end}", total=total)
                self._stream_direct(handler, entry, f"bytes={start}-{end}", head_only)
                return

        diag.log("stream_proxy", "media GET", range=range_header or f"bytes={start}-{end}", len=end - start + 1, head=head_only)

        length = end - start + 1
        if range_header:
            handler.send_response(206)
            handler.send_header("Content-Range", f"bytes {start}-{end}/{total}")
        else:
            handler.send_response(200)
        handler.send_header("Connection", "close")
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
        handler.close_connection = True
        proxy_url = entry.proxy_getter()
        close_fn = None
        try:
            status, hdrs, iterator, close_fn = self._http.open_stream(
                entry.url, entry.headers, range_header=range_header, proxy_url=proxy_url
            )
            handler.send_response(status)
            handler.send_header("Connection", "close")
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
        self._pool.shutdown()
