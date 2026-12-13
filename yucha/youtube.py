# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
"""YouTube identity, stream metadata, and locally imported browser cookies."""

import math
import os
import re
import shutil
import tempfile
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from functools import lru_cache
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

from PySide6.QtCore import QLocale

from yucha.configstore import config_dir, youtube_quality
from yucha.diagnostics import diag, sanitize_url


def youtube_format(height=720):
    height = youtube_quality(height)
    return "bestvideo[height<={0}]+bestaudio/best[height<={0}]".format(height)


def cookie_file():
    return config_dir() / "youtube-cookies.txt"


def detected_browsers():
    home = Path.home()
    config = Path(os.environ.get("XDG_CONFIG_HOME") or home / ".config")
    data = Path(os.environ.get("XDG_DATA_HOME") or home / ".local/share")
    found = []
    for name, key, commands, folder, app_id in (
        ("Firefox", "firefox", ("firefox", "firefox-esr"), "mozilla/firefox", "org.mozilla.firefox"),
        ("Chrome", "chrome", ("google-chrome", "google-chrome-stable"), "google-chrome", "com.google.Chrome"),
        ("Chromium", "chromium", ("chromium", "chromium-browser"), "chromium", "org.chromium.Chromium"),
        ("Brave", "brave", ("brave", "brave-browser"), "BraveSoftware/Brave-Browser", "com.brave.Browser"),
        ("Edge", "edge", ("microsoft-edge", "microsoft-edge-stable"), "microsoft-edge", "com.microsoft.Edge"),
        ("Opera", "opera", ("opera",), "opera", "com.opera.Opera"),
        ("Vivaldi", "vivaldi", ("vivaldi", "vivaldi-stable"), "vivaldi", "com.vivaldi.Vivaldi"),
    ):
        roots = [config / folder]
        flatpak_roots = [home / ".var/app" / app_id / "config" / folder]
        if key == "firefox":
            roots.append(home / ".mozilla/firefox")
            flatpak_roots.append(home / ".var/app" / app_id / ".mozilla/firefox")
        profile = next((root for root in roots if root.is_dir()), None)
        if profile is not None or any(shutil.which(command) for command in commands):
            found.append((name, key, str(profile or roots[0])))
        flatpak = next((root for root in flatpak_roots if root.is_dir()), None)
        if flatpak is not None or any((base / "flatpak/app" / app_id).is_dir()
                                      for base in (data, Path("/var/lib"))):
            found.append((name + " (Flatpak)", key, str(flatpak or flatpak_roots[0])))
        if key in ("firefox", "chromium"):
            snap = home / "snap" / key / "common" / (".mozilla/firefox" if key == "firefox" else "chromium")
            if snap.is_dir() or (Path("/snap/bin") / key).is_file():
                found.append((name + " (Snap)", key, str(snap)))
    return sorted(found, key=lambda item: not Path(item[2]).is_dir())


def has_account_cookies(cookies):
    names = {cookie.name for cookie in cookies.get_cookies_for_url("https://www.youtube.com") if cookie.value}
    return "LOGIN_INFO" in names and bool(names & {"SAPISID", "__Secure-1PAPISID", "__Secure-3PAPISID"})


def playback_options(proxy_url=""):
    options = {
        "ignore-config": "",
        "socket-timeout": "10",
        "write-auto-subs": "",
        "sub-langs": "en.*,{0}.*,-live_chat".format(QLocale.languageToCode(QLocale.system().language())),
    }
    if proxy_url:
        options["proxy"] = str(proxy_url)
    else:
        options["force-ipv4"] = ""
    path = cookie_file()
    if path.is_file():
        options["cookies"] = str(path)
    return options


class _CookieLogger:
    # Browser diagnostics may contain private profile data.
    def debug(self, *args, **kwargs):
        pass

    info = warning = error = debug


def extract_youtube_cookies(browser, profile=None):
    from yt_dlp.cookies import YoutubeDLCookieJar, extract_cookies_from_browser

    source = extract_cookies_from_browser(browser, profile=profile, logger=_CookieLogger())
    cookies = YoutubeDLCookieJar()
    for cookie in source:
        domain = cookie.domain.lstrip(".").casefold()
        if (domain == "youtube.com" or domain.endswith(".youtube.com")) and not cookie.is_expired():
            cookies.set_cookie(cookie)
    if not len(cookies):
        raise ValueError("No YouTube cookies found")
    return cookies


def save_cookies(cookies):
    path = cookie_file()
    temporary = None
    try:
        with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", dir=path.parent,
                                         prefix=".youtube-cookies-", delete=False) as output:
            temporary = output.name
            cookies.save(output, ignore_discard=True, ignore_expires=True)
        os.replace(temporary, path)
    finally:
        if temporary is not None:
            Path(temporary).unlink(missing_ok=True)


def video_url(value):
    if not isinstance(value, str) or len(value) > 4096:
        return ""
    try:
        url = urlsplit(value.strip())
        if url.scheme not in ("http", "https") or url.username is not None or url.port is not None:
            return ""
    except ValueError:
        return ""
    path = url.path.strip("/").split("/")
    if url.hostname == "youtu.be" and len(path) == 1:
        ident = path[0]
    elif url.hostname in ("youtube.com", "www.youtube.com", "m.youtube.com", "music.youtube.com"):
        if path == ["watch"]:
            ident = parse_qs(url.query).get("v", [""])[0]
        elif len(path) == 2 and path[0] in ("shorts", "embed", "live"):
            ident = path[1]
        else:
            return ""
    else:
        return ""
    return "https://www.youtube.com/watch?v=" + ident if re.fullmatch(r"[\w-]{11}", ident, re.ASCII) else ""


def stream_title(value):
    return " ".join(value[:400].split()) if isinstance(value, str) else ""


def resolution(value):
    return value if type(value) is int and 0 < value <= 16384 else 0


def quality_tracks(tracks):
    by_height = {}
    for track in tracks:
        if track.get("type") != "video" or track.get("albumart") or track.get("id") is None:
            continue
        height = resolution(track.get("demux-h"))
        if height >= 480 and (height not in by_height or track.get("selected")):
            by_height[height] = track
    return [(height, by_height[height]) for height in sorted(by_height, reverse=True)]


def quality_label(height):
    return {1440: "2K", 2160: "4K"}.get(height, "{}p".format(height)) if height else "—"


def track_language(track):
    code = str(track.get("lang") or "").replace("_", "-").split("-")[0]
    return _track_language(code, str(track.get("title") or "").casefold())


@lru_cache(maxsize=256)
def _track_language(code, title):
    locale = QLocale(code)
    if code and locale.language() != QLocale.Language.C:
        return locale.language()
    # libmpv's all-formats hook keeps yt-dlp's language in the title, not lang.
    for language in QLocale.Language:
        if language in (QLocale.Language.AnyLanguage, QLocale.Language.C):
            continue
        names = (QLocale.languageToString(language), QLocale(language).nativeLanguageName())
        if any(name and re.search(r"(?<!\w)" + re.escape(name.casefold()) + r"(?!\w)", title)
               for name in names):
            return language
    return QLocale.Language.AnyLanguage


def subtitle_tracks(tracks):
    allowed = {QLocale.system().language(), QLocale.Language.English}
    return [track for track in tracks if track.get("type") == "sub" and track_language(track) in allowed]


def audio_tracks(tracks):
    by_language = {}
    for track in tracks:
        if track.get("type") != "audio":
            continue
        language = track_language(track)
        previous = by_language.get(language)
        rank = lambda item: tuple(item.get(key) or 0 for key in
                                  ("demux-bitrate", "demux-channel-count", "demux-samplerate"))
        if previous is None or rank(track) > rank(previous):
            by_language[language] = track
    return [(QLocale.languageToString(language) if language != QLocale.Language.AnyLanguage else "Audio", track)
            for language, track in by_language.items()]


_CODEC_MAP = (
    ("ass", "ass"),
    ("srt", "subrip"),
    ("vtt", "webvtt"),
    ("opus", "opus"),
    ("vp9", "vp9"),
    ("avc1.", "h264"),
    ("av01.", "av1"),
    ("mp4a.", "aac"),
    ("hev1.", "hevc"),
)


def _map_codec(codec):
    if not codec:
        return None
    text = str(codec)
    for prefix, mapped in _CODEC_MAP:
        if text == prefix or (prefix.endswith(".") and text.startswith(prefix)):
            return mapped
    return None


def edl_escape(text):
    raw = str(text or "")
    return "%{}%{}".format(len(raw.encode("utf-8")), raw)


def _safe_int(value):
    try:
        number = int(math.floor(float(value)))
    except (TypeError, ValueError):
        return 0
    return number if -10**12 < number < 10**12 else 0


def build_edl_payload(info, register_stream_fn=None, default_urls_out=None):
    """Build an mpv edl:// payload from yt-dlp info, proxying media URLs if given."""
    if not isinstance(info, dict) or info.get("is_live"):
        return None
    formats = info.get("formats") or []
    if not formats:
        return None

    requested = info.get("requested_formats") or info.get("requested_downloads") or []
    default_ids = {track.get("format_id") for track in requested if track.get("format_id")}
    duration = _safe_int(info.get("duration"))
    tbr_only = all(
        track.get("tbr") and not track.get("abr") and not track.get("vbr")
        for track in formats
    )
    has_video_only = any(
        track.get("vcodec") and track.get("vcodec") != "none"
        and (not track.get("acodec") or track.get("acodec") == "none")
        for track in formats
    )

    streams = []
    next_program_id = 0
    for index in range(len(formats) - 1, -1, -1):
        track = formats[index]
        raw_url = track.get("url")
        if track.get("fragments") or not isinstance(raw_url, str) or not raw_url.startswith(("http://", "https://")):
            continue
        vcodec = track.get("vcodec")
        acodec = track.get("acodec")
        tracks = []
        if vcodec and vcodec != "none":
            tracks.append(("video", _map_codec(vcodec)))
        if acodec and acodec != "none":
            ext_codec = {"mp3": "mp3", "opus": "opus"}.get(track.get("ext"))
            tracks.append(("audio", _map_codec(acodec) or ext_codec))
        if not tracks:
            continue
        # Delay-opened EDL requires separate audio/video streams; skip muxed fallback.
        if len(tracks) > 1 and has_video_only:
            continue

        headers = track.get("http_headers") or info.get("http_headers") or {}
        target_url = register_stream_fn(raw_url, headers) if register_stream_fn is not None else raw_url
        is_default = track.get("format_id") in default_ids
        if is_default and default_urls_out is not None:
            default_urls_out.append(target_url)
        dominated = bool(vcodec and vcodec != "none") or not has_video_only
        hdr = ["!new_stream", "!no_clip", "!no_chapters"]
        for media_type, codec in tracks:
            props = ""
            if media_type == "video":
                props = ",w={},h={},fps={}".format(
                    _safe_int(track.get("width")),
                    _safe_int(track.get("height")),
                    _safe_int(track.get("fps")),
                )
            elif media_type == "audio":
                props = ",samplerate={}".format(_safe_int(track.get("asr")))
            hdr.append("!delay_open,media_type={},codec={}{}".format(media_type, codec or "null", props))
            byterate = 0
            rates = ("tbr",) if tbr_only else (("vbr",) if media_type == "video" else ("abr",)) if len(tracks) > 1 else ("tbr", "vbr", "abr")
            for key in rates:
                rate = _safe_int(track.get(key))
                if rate > 0:
                    byterate = rate * 1000 // 8
                    break
            title = str(track.get("format") or track.get("format_note") or "")
            if len(tracks) > 1:
                title = (title + " " if title else "") + f"muxed-{index + 1}"
            meta = "!track_meta,title={},byterate={}".format(edl_escape(title), byterate)
            if dominated:
                meta += ",program_id={}".format(next_program_id)
            if is_default:
                meta += ",flags=default"
            hdr.append(meta)
        if dominated:
            next_program_id += 1
        params = ",length={}".format(duration) if duration > 0 else ""
        hdr.append(edl_escape(target_url) + params)
        streams.append(";".join(hdr))

    if not streams:
        return None

    tags = []
    for key, tag in (("title", "title"), ("uploader", "uploader"), ("channel_url", "channel_url")):
        val = info.get(key)
        if val:
            tags.append(f"{tag}={edl_escape(val)}")
    if tags:
        streams.append("!global_tags," + ",".join(tags))
    edl = "edl://" + ";".join(streams)

    subtitles = []
    for lang, sub_info in sorted((info.get("requested_subtitles") or {}).items()):
        if not isinstance(sub_info, dict):
            continue
        sub_url = sub_info.get("url")
        if sub_info.get("data") is not None:
            sub_src = "memory://" + str(sub_info["data"])
        elif isinstance(sub_url, str) and sub_url.startswith(("http://", "https://")):
            sub_src = register_stream_fn(sub_url, info.get("http_headers") or {}) if register_stream_fn is not None else sub_url
        else:
            continue
        sub_edl = "edl://!no_clip;!delay_open,media_type=sub"
        sub_codec = _map_codec(sub_info.get("ext"))
        if sub_codec:
            sub_edl += ",codec=" + sub_codec
        sub_edl += ";" + edl_escape(sub_src)
        subtitles.append({
            "edl": sub_edl,
            "title": str(sub_info.get("name") or sub_info.get("ext") or lang),
            "lang": str(lang or "-"),
        })

    chapters = []
    for idx, ch in enumerate(info.get("chapters") or [], start=1):
        if isinstance(ch, dict) and ch.get("start_time") is not None:
            chapters.append({
                "time": float(ch["start_time"]),
                "title": str(ch.get("title") or f"Chapter {idx:02d}"),
            })

    canonical = video_url(info.get("webpage_url") or "") or str(info.get("webpage_url") or "")
    return {
        "url": canonical,
        "edl": edl,
        "title": stream_title(info.get("title")),
        "duration": duration,
        "subtitles": subtitles,
        "chapters": chapters,
    }


class _YtdlLogger:
    def debug(self, msg):
        if diag.is_enabled():
            diag.log("ytdl", str(msg))

    def info(self, msg):
        diag.log("ytdl", str(msg))

    def warning(self, msg):
        diag.log("ytdl", "warn: " + str(msg))

    def error(self, msg):
        diag.log("ytdl", "error: " + str(msg))


class YouTubeResolver(object):
    """In-process PlaybackYDL cache and background pre-resolver for YouTube links."""

    TTL = 1800.0

    def __init__(self, register_stream_fn=None, proxy_getter=None, on_error=None, prewarm_fn=None):
        self._register_stream = register_stream_fn
        self._proxy_getter = proxy_getter or (lambda: "")
        self._on_error = on_error
        self._prewarm = prewarm_fn
        self._height = 720
        self._lock = threading.Lock()
        self._cache = {}
        self._futures = {}
        self._executor = ThreadPoolExecutor(max_workers=2, thread_name_prefix="yucha-ytdl")

    def set_quality(self, height):
        value = youtube_quality(height)
        with self._lock:
            if value != self._height:
                self._height = value
                self._cache.clear()

    def invalidate(self):
        with self._lock:
            self._cache.clear()
            self._futures.clear()

    def invalidate_url(self, url):
        canonical = video_url(url)
        if not canonical:
            return
        with self._lock:
            for key in [k for k in self._cache if k[0] == canonical]:
                self._cache.pop(key, None)
            for key in [k for k in self._futures if k[0] == canonical]:
                self._futures.pop(key, None)

    def _cookie_stamp(self):
        path = cookie_file()
        try:
            return path.stat().st_mtime_ns if path.is_file() else 0
        except OSError:
            return 0

    def _key(self, url):
        return (url, self._height, self._proxy_getter(), self._cookie_stamp())

    def prefetch(self, url, on_title=None):
        canonical = video_url(url)
        if not canonical:
            return None
        key = self._key(canonical)
        with self._lock:
            cached = self._cache.get(key)
            if cached and (time.monotonic() - cached["ts"]) < self.TTL:
                if on_title and cached["payload"].get("title"):
                    on_title(canonical, cached["payload"]["title"])
                return None
            fut = self._futures.get(key)
            if fut is None:
                fut = self._executor.submit(self._extract, canonical, key, on_title)
                self._futures[key] = fut
            return fut

    def get_cached_payload(self, url):
        canonical = video_url(url)
        if not canonical:
            return None
        key = self._key(canonical)
        with self._lock:
            cached = self._cache.get(key)
            if cached and (time.monotonic() - cached["ts"]) < self.TTL:
                return cached["payload"]
        return None

    def resolve_payload(self, url, timeout=40.0):
        canonical = video_url(url)
        if not canonical:
            return None
        key = self._key(canonical)
        with self._lock:
            cached = self._cache.get(key)
            if cached and (time.monotonic() - cached["ts"]) < self.TTL:
                return cached["payload"]
            fut = self._futures.get(key)
            if fut is None:
                fut = self._executor.submit(self._extract, canonical, key, None)
                self._futures[key] = fut
        try:
            return fut.result(timeout=timeout)
        except Exception:
            return None

    def _extract(self, canonical, key, on_title):
        from yucha.ytdl import PlaybackYDL

        _url, height, proxy_url, _stamp = key
        sys_lang = QLocale.languageToCode(QLocale.system().language())
        opts = {
            "quiet": not diag.is_enabled(),
            "no_warnings": not diag.is_enabled(),
            "logger": _YtdlLogger(),
            "skip_download": True,
            "ignoreconfig": True,
            "noplaylist": True,
            "socket_timeout": 10,
            "retries": 2,
            "extractor_retries": 2,
            "concurrent_fragment_downloads": 4,
            "format": youtube_format(height),
            "writesubtitles": True,
            "writeautomaticsub": True,
            "subtitleslangs": ["en.*", f"{sys_lang}.*", "-live_chat"],
            "subtitlesformat": "ass/srt/best",
        }
        if proxy_url:
            opts["proxy"] = proxy_url
        else:
            opts["source_address"] = "0.0.0.0"
        cfile = cookie_file()
        if cfile.is_file():
            opts["cookiefile"] = str(cfile)
        node = shutil.which("node")
        if node:
            opts["js_runtimes"] = {"node": {"path": node}}
        t0 = time.monotonic()
        diag.log(
            "ytdl",
            "extract start",
            url=canonical,
            height=height,
            proxy=sanitize_url(proxy_url) or "direct",
            cookies=cfile.is_file(),
            node=bool(node),
        )
        try:
            with PlaybackYDL(opts) as ydl:
                info = ydl.extract_info(canonical, download=False)
        except Exception as exc:
            msg = " ".join(str(exc or "").split())
            diag.log("ytdl", "extract failed", url=canonical, ms=int((time.monotonic() - t0) * 1000), err=msg)
            lower = msg.casefold()
            if self._on_error is not None:
                self._on_error(canonical, msg, "sign in to confirm" in lower and "not a bot" in lower)
            with self._lock:
                self._futures.pop(key, None)
            if "sign in to confirm" in lower and "not a bot" in lower:
                return {"url": canonical, "abort": True, "error": msg}
            return None

        default_urls = []
        payload = build_edl_payload(info, self._register_stream, default_urls_out=default_urls)
        if payload is None:
            diag.log("ytdl", "extract returned no EDL", url=canonical, ms=int((time.monotonic() - t0) * 1000))
            with self._lock:
                self._futures.pop(key, None)
            return None
        req = (info.get("requested_formats") or []) if isinstance(info, dict) else []
        req_desc = ",".join(
            f"{t.get('format_id')}:{t.get('vcodec') or t.get('acodec')}@{t.get('height') or t.get('abr')}"
            for t in req
        )
        diag.log(
            "ytdl",
            "extract ok",
            url=canonical,
            ms=int((time.monotonic() - t0) * 1000),
            selected=req_desc or "none",
            prewarm=len(default_urls),
        )
        payload["url"] = canonical
        if self._prewarm is not None and default_urls:
            try:
                self._prewarm(default_urls)
            except Exception:
                pass
        if on_title and payload.get("title"):
            try:
                on_title(canonical, payload["title"])
            except Exception:
                pass
        with self._lock:
            self._futures.pop(key, None)
            self._cache[key] = {"ts": time.monotonic(), "payload": payload}
        return payload

    def shutdown(self):
        try:
            self._executor.shutdown(wait=False, cancel_futures=True)
        except Exception:
            pass
