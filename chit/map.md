# map

Read only the row the task needs. Do not read `third_party/` or `packaging/appimage/build/` unless the user asked to update that tree.

## Own code
- `yucha/app.py` — starts Qt with shared OpenGL contexts for detached video, builds the client, calls `launch_player`.
- `yucha/window.py` — playlist, chat, seek, volume, settings, Picture-in-Picture; `EdgeScroll` and `ScrollEdges` standardize external scrollbars. Large. Search a class. Do not read the whole file.
- `yucha/engine.py` — `Picture` draws the video through `libmpv` and signals rejected YouTube sessions to the window. This is the player.
- `yucha/youtube.py` — canonical YouTube URLs, track filtering, browser cookie import and private local storage, `yt-dlp` playback options.
- `yucha/ytdl.py` — yt-dlp entry point; keeps extractor cookie changes in memory so it cannot overwrite imported sessions.
- `yucha/session.py` — Syncplay client. `mpv --version`, then attach to the `libmpv` socket. Does not start a second player.
- `yucha/player_ui.py` — methods Syncplay calls. Forwards them. Does not draw.
- `yucha/bridge.py` — writes those calls to `events.jsonl` for the window.
- `yucha/system.py` — open a file in an already running window, sleep inhibit, notifications, KDE window-menu activation.
- `yucha/configstore.py` — saved host, room, and settings.
- `yucha/i18n.py` — reads `languages/*.ini`. A line is `id = English original = text shown`.
- `languages/` — English and Russian ini files. The id is a number.
- `tests/test_guards.py`, `tests/test_system.py`, `tests/test_release.py`, `tests/test_color.py` — config, system, release, and room checks.
- `tests/test_automation.py` — runtime-pin refresh and uploaded asset/channel verification.
- `tests/test_window.py` — Qt control, settings, and overlay regressions. Runs offscreen without mpv or a room server.

## Packaging
- `packaging/appimage/build.sh` — bundles `libmpv` and PipeWire client modules, removes absolute RPM library search paths, stages libva and Fontconfig fallbacks, and builds the image.
- `packaging/appimage/build-ci.sh` — builds in the AlmaLinux 10.3 image specified by the adjacent Dockerfile and writes zsync metadata on the runner.
- `packaging/appimage/verify.py` — checks final update metadata, zsync contents and release checksums.
- `packaging/flatpak/build-test.sh` — standalone x86_64 test builder, selected with `include_flatpak` in a manual dev run.
- `.github/actions/build/` — shared desktop build and dependency cache.
- `packaging/appimage/check-abi.py` — rejects ELF dependencies newer than glibc 2.39 before publication, including dependency prereleases.
- `packaging/appimage/AppRun` — prefers host libva and Fontconfig, selects the matching fallback when needed, and sets driver, PipeWire, and player paths.
- `requirements.txt` — `PySide6_Essentials`, Twisted, `python-mpv`, and `yt-dlp` with its default dependencies.
- `.github/workflows/appimage.yml` — manual package checks; an explicit `refresh_stable` request can refresh stable assets after automation-only changes.
- `packaging/release/rebuild.py` — optional manual stable asset refresh from `main`, allowed only when application and packaging sources still match the existing stable tag; does not move the tag or change the version.
- `.github/workflows/release.yml` — a merge from `dev` into `main` raises Y, publishes, then merges the published commit back into `dev`. Pending dependency changes block publication; successful publication refreshes the dev draft.
- `.github/workflows/dev.yml` — tests every dev push and updates the existing draft without a tag; Flatpak test packages require a manual request.
- `.github/workflows/weekly-deps.yml` — freezes the Friday deps source and version, scans and builds it, then publishes the dependency prerelease.
- `.github/workflows/dependency-pins.yml` — refreshes Python, Node.js and appimagetool pins through verified PRs to deps. Dependabot tracks the AppImage Dockerfile and pinned Actions.
- `.github/workflows/trivy.yml` — runs the pinned Trivy Action on the exact repository and resolved Python packages. `trivy-scheduled.yml` verifies fixes and removes expired or unmatched waivers through deps PRs.
- `.github/workflows/dependency-checks.yml` runs read-only dependency PR checks. `merge-deps.yml` merges verified revisions and calls the checks directly for updater dispatches. `route-dependabot.yml` routes security PRs from main to deps.
- `.github/workflows/appimage-channel.yml` — updates the Pages zsync channel after stable or prerelease publication.
- `packaging/appimage/smoke.sh` — opens the final AppImage under native X11 and Wayland in CI.
- `packaging/release/` — version allocation, notes, verified asset publication and safe synchronization of `main`, `dev` and `deps`. Not the player.

## Libraries
- `libmpv` — decodes and draws. EPEL package copied together with RPM Fusion FFmpeg at build time.
- `python-mpv` — the binding `engine.py` uses to call `libmpv`.
- `yt-dlp` with `yt-dlp-ejs` and `Node.js` — resolve YouTube streams for `libmpv` and import browser cookies; `secretstorage` reads Chromium keys through Linux Secret Service. AppImage bundles the runtime and Python wheels.
- `PySide6_Essentials` — the window. Used modules: QtCore, QtGui, QtWidgets, QtDBus, QtOpenGLWidgets.
- Twisted — the room connection in `session.py`.
- Syncplay — unmodified tree in `third_party/syncplay`. Imported pieces: `client`, `messages`, `constants`, `players/mpv.py`. Its GUI is not started.

## Do not open
- `third_party/mpv` — source snapshot. Not built, not shipped.
- `third_party/syncplay/syncplay/ui/` — Syncplay's window.
- `packaging/appimage/build/` — local build output.
