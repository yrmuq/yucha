# map

Read only the row the task needs. Do not read `third_party/` or `packaging/appimage/build/` unless the user asked to update that tree.

## Rust workspace

- `Cargo.toml`, `Cargo.lock` and `rust-toolchain.toml` — the shipped Rust desktop, room client and shared libraries. Workspace versions are injected together for numbered builds.
- `crates/syncplay-client` — Tokio room connection, proxy and STARTTLS, protocol, playback clock, shared lists, media privacy, controller roles and watched history. The protocol distinguishes initial room history from fresh shares and removes the share marker before handing links to the player. The caller owns playback. `tests/interoperability.rs` accepts a separately installed server over loopback.
- `crates/yucha-media` — canonical YouTube watch URLs shared by room and desktop code. Only the manual input also accepts bare video IDs.
- `crates/yucha-youtube` — native Rust YouTube extractor adapted from yt-dlp 2026.12.12 with `yt-dlp-ejs` 0.9.0 running inside an embedded sandboxed V8 (`v8` crate) worker. `challenge.rs` keeps compiled `{n, sig}` solver closures warm in memory, caches preprocessed player scripts and `sts` atomically on disk per channel, isolates cold AST preprocessing in a one-shot thread with a shared watchdog termination timer, and measures exact wall/thread-CPU times. `client.rs` reuses gzip-enabled HTTP/2+IPv4/proxy connection pools (without baking cookies), batches initial InnerTube profiles in parallel with speculative `base.js` prefetching, and handles dynamic fallbacks. Also provides `hls.rs`, `segments.rs`, `dash.rs`, `dash_segments.rs`, `expiry.rs`, `metadata.rs`, `tracks.rs`, `innertube.rs`, `locations.rs`, `login.rs`, `page.rs` and `player_version.rs`.
- `crates/yucha-desktop/src/wayland_icon.rs` — Wayland launcher identity for the main and picture-in-picture windows and direct icon delivery to supported desktops.
- `crates/yucha-core` — settings and separate dev profile, translations, playlist, shortcuts, timeline, participant changes and conversion between room events and player actions.
- `crates/yucha-desktop` — native egui player. `main.rs` connects the room client, video backend (`App::logic` + `App::on_exit`), auto-PiP, Flatpak drop fallbacks, settings and file picker. `chrome.rs`, `bar.rs`, `sidebar.rs` and `overlay.rs` draw the player, deferred PiP viewport (with inline quick chat and unified shortcuts), controls, resizable room sidebar (file name/size rows, home button, playlist auto-scroll) and deduplicated seek notices. `sidebar.rs` installs the UI fonts and configures their pixel alignment. `fit.rs` sizes floating windows on load. `volume.rs` draws both main and PiP volume panels. `tracks.rs` labels local and YouTube tracks. `settings/components.rs` lists the main components in About.
- `crates/yucha-desktop/src/settings` — live settings draft (including the 5-click About logo Dev tab toggle), shared buttons and field styling in `controls.rs`, selection indicators in `tabbar.rs`, system font selection and dropdowns in `menus.rs`, horizontal page transitions in `pages.rs`, shared dialog motion in `bounce.rs`, color drafts in `color.rs` and room cards and editor in `rooms.rs`. Desktop `join.rs` manages confirmed switches, and `crates/yucha-core/src/config/rooms.rs` stores room profiles.
- `crates/yucha-desktop/src/corners.rs` — shared clipping for software video, floating windows and modal backdrops.
- `crates/yucha-desktop/src/palette` — defines standard and Rose colors, follows system brightness and samples the active wallpaper or a selected image for light and dark Material You palettes on a worker thread.
- `crates/yucha-desktop/src/drop_files.rs` — Wayland, X11 and document portal file drops for playback and theme images, grouping unreadable Flatpak drops for folder/file picker fallback.
- `crates/yucha-desktop/src/playback` — runtime-loaded libmpv with hardware OpenGL FBO rendering + SDF rounded corners (`gl.rs`, `mpv.rs`) shared across main window and deferred PiP, automatic software fallback, smooth interpolated playback position, local `chapter-list` parsing and local media commands.

- `crates/yucha-desktop/src/videos.rs` and `youtube/mod.rs` — direct playback requests, quality and language changes, recovery, background preparation, media connection reuse and cached results by profile. `crates/yucha-core/src/playlist.rs` marks unopened room links for anonymous background preparation.
- `crates/yucha-desktop/src/youtube/formats.rs` ranks complete streams within the selected quality limit and groups alternate audio encodings by track. `youtube/formats/direct.rs` adapts `yucha-youtube::VideoInfo` (rejecting live/upcoming/post-live streams) and maps extractor errors. `youtube/formats/adaptive.rs` selects on-demand tracks and preserves quality and language across sources using `yucha-youtube::{hls, segments}`. `youtube/relay/segments.rs` prefetches up to three parts ahead with stall-based timeouts and serves local playlists to mpv. `youtube/relay.rs` opens video and audio over independent HTTP/1.1 connections in parallel, staggers fallback requests for slow direct and segmented streams, retries each track independently, identifies the failed encoding, prioritizes seeks, caches a bounded range of data, resets transient speculative failures when active playback catches up and resumes interrupted downloads. `youtube/captions.rs` converts selected ASS/SSA, SRT, WebVTT or timed JSON3 subtitles to local plain-text WebVTT. `videos.rs` keeps selections across quality changes. `bar.rs` and `chrome.rs` share seekable chapter marks with Picture-in-Picture.
- `crates/yucha-desktop/src/services/youtube_ui.rs` handles profile and file selection and guards retries after sign-in. `youtube/browser.rs` discovers RPM/DEB, Flatpak, Snap and AppImage profiles (ignoring Flatpak private XDG dirs) and stores a private YouTube cookie copy from either a profile or an exported file. `youtube/auth.rs` and `youtube/keyring.rs` decrypt Firefox and Chromium-based cookies (querying KWallet / Secret Service over `zbus` when `v11` needs a stored key), filter the chosen session and check for account cookies locally.
- `crates/yucha-desktop/src/services.rs`, `services/youtube_ui.rs` — YouTube session dialog, direct release checks and link dialog.
- `crates/yucha-desktop/src/instance.rs` — channel-specific window and file handoff. `desktop.rs` handles private alerts, background notifications and sleep inhibition. `diagnostics.rs` maintains the optional event log and exports fixed labels, codes and per-lookup stage & embedded V8 wall/CPU timings on request.

## Packaging and automation

- `.github/project.yml` — shared `yrmuq/.github` desktop profile contract, identifiers, inputs, and build/verification commands.
- `packaging/install-deps.sh` & `packaging/check.sh` — runner system dependency setup (libmpv, FFmpeg and Rust) and native player checks.
- `packaging/appimage/` — assembles the Rust/libmpv `AppDir`, runs unit and decoder checks, and delegates AppImage/zsync creation to `yrmuq/.github`.
- `packaging/flatpak/` & `packaging/tests/` — Flatpak manifest (`org.yqhome.yucha.json`), builder, OSTree signature check, native X11/Wayland tests, and Gear Lever upgrade check.
- `.github/workflows/` — thin callers to `yrmuq/.github@main` (`dev.yml`, `release.yml`, `check.yml`, `infra.yml`, `trivy.yml`, `sync-dev.yml`, `version.yml`, `verify-packages.yml`, `recover.yml`).
- `renovate.json` — inherits shared policy `github>yrmuq/.github`.

## Archive — Python desktop and compatibility tests
- `yucha/app.py` — starts Qt with shared OpenGL contexts for detached video, builds the client, calls `launch_player`.
- `yucha/window.py` — playlist, chat, seek, volume, settings, Picture-in-Picture; `EdgeScroll` and `ScrollEdges` standardize external scrollbars. Large. Search a class. Do not read the whole file.
- `yucha/engine.py` — `Picture` draws the video through `libmpv`, caches observed properties, and signals rejected/failed YouTube sessions to the window. This is the player.
- `yucha/youtube.py` — canonical YouTube URLs, track filtering, browser cookie import, EDL building, and in-process warm `YouTubeResolver`.
- `yucha/yucha_stream.lua` — pre-load mpv hook serving pre-resolved/Range-proxied YouTube streams before `ytdl_hook`.
- `yucha/stream_proxy.py` — local HTTP Range-prefetching proxy (`curl_cffi` HTTP/2 + fallback) and `/resolve` endpoint for `libmpv`.
- `yucha/diagnostics.py` — debug-mode ring buffer, stderr mirror, and sanitized log report exporter.
- `yucha/proxy.py` — Xray (VLESS Reality/XHTTP/etc.), sing-box, and manual proxy config/lifecycle and core downloader.
- `yucha/ytdl.py` — yt-dlp entry point; keeps extractor cookie changes in memory so it cannot overwrite imported sessions.
- `yucha/session.py` — Syncplay client with optional authenticated SOCKS5, HTTP or HTTPS tunnel endpoint (`ProxyEndpoint`); `mpv --version`, then attach to the `libmpv` socket. Does not start a second player.
- `yucha/player_ui.py` — methods Syncplay calls. Forwards them. Does not draw.
- `yucha/bridge.py` — writes those calls to `events.jsonl` for the window.
- `yucha/system.py` — open a file in an already running window, retrieve drops through the desktop portal, sleep inhibit, notifications, KDE window-menu activation.
- `yucha/configstore.py` — saved host, room, and settings.
- `yucha/i18n.py` — reads `languages/*.ini`. A line is `id = English original = text shown`.
- `languages/` — English and Russian ini files. The id is a number.
- `tests/test_regressions.py`, `tests/test_guards.py`, `tests/test_system.py`, `tests/test_appimage.py`, `tests/test_color.py`, `tests/test_proxy.py` — config, system, packaging contract, room, proxy, and Range-stream checks.
- `tests/test_window.py`, `tests/test_engine.py`, `tests/test_youtube.py`, `tests/test_ytdl.py` — Qt UI, libmpv/Lua hook, YouTube resolver, and cookie guard regressions.
- `requirements.txt` — legacy tests only. PySide6 Essentials, Jeepney, Twisted, python-mpv and yt-dlp with `curl-cffi` and `secretstorage` extras.

### Libraries used by the legacy client
- `libmpv` — decodes and draws. Ubuntu package copied together with its FFmpeg libraries at build time.
- `python-mpv` — the binding `engine.py` uses to call `libmpv`.
- `yt-dlp` with `yt-dlp-ejs` and `Node.js` — resolve YouTube streams for `libmpv` and import browser cookies; `secretstorage` reads Chromium keys through Linux Secret Service.
- `PySide6_Essentials` — the window. Used modules: QtCore, QtGui, QtWidgets, QtDBus, QtOpenGLWidgets.
- Jeepney — typed D-Bus messages for notifications and sleep inhibition in `system.py`.
- Twisted — the room connection in `session.py`.
- Syncplay — unmodified tree in `third_party/syncplay`. Imported pieces: `client`, `messages`, `constants`, `players/mpv.py`. Its GUI is not started.

## Do not open
- `third_party/mpv` — source snapshot. Not built, not shipped.
- `third_party/syncplay/syncplay/ui/` — Syncplay's window.
- `packaging/appimage/build/` — local build output.
