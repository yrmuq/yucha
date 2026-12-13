# map

Read only the row the task needs. Do not read `third_party/` or `packaging/appimage/build/` unless the user asked to update that tree.

## Own code
- `yucha/app.py` — starts Qt with shared OpenGL contexts for detached video, builds the client, calls `launch_player`.
- `yucha/window.py` — playlist, chat, seek, volume, settings, Picture-in-Picture; `EdgeScroll` and `ScrollEdges` standardize external scrollbars. Large. Search a class. Do not read the whole file.
- `yucha/engine.py` — `Picture` draws the video through `libmpv`, caches observed properties, and signals rejected/failed YouTube sessions to the window. This is the player.
- `yucha/youtube.py` — canonical YouTube URLs, track filtering, browser cookie import, EDL building, and in-process warm `YouTubeResolver`.
- `yucha/yucha_stream.lua` — pre-load mpv hook serving pre-resolved/Range-proxied YouTube streams before `ytdl_hook`.
- `yucha/stream_proxy.py` — local HTTP Range-prefetching proxy (`curl_cffi` HTTP/2 + fallback) and `/resolve` endpoint for `libmpv`.
- `yucha/diagnostics.py` — debug-mode ring buffer, stderr mirror, and sanitized log report exporter.
- `yucha/proxy.py` — Xray (VLESS Reality/XHTTP/etc.), sing-box, and manual proxy config/lifecycle and core downloader.
- `yucha/ytdl.py` — yt-dlp entry point; keeps extractor cookie changes in memory so it cannot overwrite imported sessions.
- `yucha/session.py` — Syncplay client with optional SOCKS5/HTTP tunnel endpoint (`ProxyEndpoint`); `mpv --version`, then attach to the `libmpv` socket. Does not start a second player.
- `yucha/player_ui.py` — methods Syncplay calls. Forwards them. Does not draw.
- `yucha/bridge.py` — writes those calls to `events.jsonl` for the window.
- `yucha/system.py` — open a file in an already running window, retrieve drops through the desktop portal, sleep inhibit, notifications, KDE window-menu activation.
- `yucha/configstore.py` — saved host, room, and settings.
- `yucha/i18n.py` — reads `languages/*.ini`. A line is `id = English original = text shown`.
- `languages/` — English and Russian ini files. The id is a number.
- `tests/test_guards.py`, `tests/test_system.py`, `tests/test_release.py`, `tests/test_color.py`, `tests/test_proxy.py` — config, system, release, room, proxy, and Range-stream checks.
- `tests/test_automation.py` — runtime-pin refresh and uploaded asset/channel verification.
- `tests/test_window.py` — Qt control, settings, and overlay regressions. Runs offscreen without mpv or a room server.

## Packaging and automation

- `packaging/appimage/` — bundles the Ubuntu runner's libmpv, Qt platform support, Python and Node, checks the final image for host libraries, and smoke-tests X11 and Wayland on Ubuntu and Fedora.
- `packaging/flatpak/` — assembles and tests the x86_64 sandbox, then signs the stable OSTree repo and generates the installer and bundle.
- `.github/actions/build/` — shared desktop build, cache and smoke tests.
- `.github/workflows/dev.yml` — classifies dev pushes and publishes the draft packages for program changes.
- `.github/workflows/release.yml` — publishes feature and weekly stable releases. `packaging/release/` selects the exact source, allocates versions and verifies published assets.
- `trivy.yml` and `trivy-scheduled.yml` — exact-source dependency scans and trusted verification of fixes for PRs targeting main.
- `dependency-pins.yml`, `dependency-checks.yml`, `merge-deps.yml` and `sync-main.yml` — trusted dependency proposals, build checks, automatic merges and synchronization with dev.
- `requirements.txt` — PySide6 Essentials, Twisted, python-mpv and yt-dlp with `curl-cffi` and `secretstorage` extras.

## Libraries
- `libmpv` — decodes and draws. Ubuntu package copied together with its FFmpeg libraries at build time.
- `python-mpv` — the binding `engine.py` uses to call `libmpv`.
- `yt-dlp` with `yt-dlp-ejs` and `Node.js` — resolve YouTube streams for `libmpv` and import browser cookies; `secretstorage` reads Chromium keys through Linux Secret Service. AppImage bundles the runtime and Python wheels.
- `PySide6_Essentials` — the window. Used modules: QtCore, QtGui, QtWidgets, QtDBus, QtOpenGLWidgets.
- Twisted — the room connection in `session.py`.
- Syncplay — unmodified tree in `third_party/syncplay`. Imported pieces: `client`, `messages`, `constants`, `players/mpv.py`. Its GUI is not started.

## Do not open
- `third_party/mpv` — source snapshot. Not built, not shipped.
- `third_party/syncplay/syncplay/ui/` — Syncplay's window.
- `packaging/appimage/build/` — local build output.
