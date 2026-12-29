<div align="center">
  <img src="assets/logo.webp" alt="yucha" width="96">
  <h1>yucha</h1>

  [![License: GPL v3+](https://img.shields.io/badge/License-GPLv3%2B-blue.svg)](https://www.gnu.org/licenses/gpl-3.0)
  [![Latest stable release](https://img.shields.io/github/v/release/yrmuq/yucha)](https://github.com/yrmuq/yucha/releases/latest)
</div>

---

> [!NOTE]
> AppImage and Flatpak builds from this branch run the Rust desktop. Development builds use a separate profile. You can try them alongside your stable player without changing its settings or room.
>
> yucha is under active development. Behavior can change, bugs may occur, and saved settings may become outdated. `Settings` → `General` → `Reset` restores appearance and general defaults while preserving saved rooms. Both Reset buttons save immediately. `Cancel` does not undo a reset.

---

> [!WARNING]
> yucha bundles `libmpv`. Redistribution must retain the applicable license and attribution notices and provide corresponding source where required by the GPL. See the [third-party notices](NOTICE).

---

yucha is a Linux media player for watching local files and YouTube together. Its Rust client speaks the Syncplay protocol. The egui window combines video, playback controls, the playlist, and room chat.

<table align="center"><tr><td align="center"><img src="assets/screenshot-dark.webp" alt="Dark Theme"><br>Dark Theme</td><td align="center"><img src="assets/screenshot-light.webp" alt="Light Theme"><br>Light Theme</td></tr></table>

---

## Features

- Local video and YouTube playback with synchronized rooms on public or self-hosted Syncplay servers.
- Share YouTube links in a room, chat, signal readiness, and synchronize playback.
- Choose YouTube resolution up to 4K. Gray sections of the seek bar show buffered ranges. Change quality during playback while keeping your place. Choose audio and subtitle tracks on local files and YouTube videos when available. YouTube lists English and system-language subtitles, preferring authored tracks to automatic ones. Only the selected track downloads. Click a chapter mark in the main window or Picture-in-Picture to jump to its start.
- Yucha prioritizes the new position after a seek. Opening the link dialog starts yt-dlp up to 30 seconds in advance, without sending a URL or loading cookies. Playback takes priority over background lookups. If a track is slow to respond, the player tries another encoding while the first one is still loading. Your selected language and manual quality setting stay in effect. When you add YouTube links, Yucha starts looking up their tracks and buffers the start of the next video. It uses your imported session for links you add yourself. You can open that video as soon as its track list arrives, while audio and video are still loading. Yucha can reuse links for up to 30 minutes and refreshes them on demand if YouTube sets an earlier expiry. Importing a new copy of your YouTube cookies invalidates cached links.
- The player uses hardware decoding when supported and switches to software if needed.
- Yucha uses the original yt-dlp to open YouTube videos. It supports direct files and unencrypted on-demand HLS and static DASH streams, including separate audio. It loads the next parts in parallel and can switch to another available stream after an interruption, keeping the quality, language, playback position and pause state. After 15 seconds of steady playback, it can recover again if another interruption occurs. AppImage and Flatpak include QuickJS-NG and the standalone Linux build of yt-dlp with its own Python runtime. No system Python is required.
- Route YouTube and update checks through HTTP, HTTPS, SOCKS5 or an installed Xray or sing-box engine. Room connections can use the same proxy. Requests stop if the selected proxy fails.
- Frameless Picture-in-Picture in a separate window with the same playback session, activated by a shortcut or minimizing the player.
- Choose System, Light, Dark, Rose Black or Rose White. The interface language can follow the system or your own selection.
- Desktop notifications for background chat and sleep inhibition during playback.
- Toggle animations and Material You in Theme. On KDE Plasma, Material You samples the active wallpaper on the primary display independently of the desktop accent. The selected theme controls brightness. Drop an image on the Theme tab to use it instead, or choose Desktop wallpaper to follow wallpaper changes again.

---

<details>
<summary><h2>Controls & Shortcuts</h2></summary>

| Input | Action |
| --- | --- |
| `Drag & Drop` / `Open With` / playlist `+` | Add local media on Wayland or X11. The first item opens paused. Later additions leave playback unchanged. |
| `Ctrl+L` / playlist link icon | Right-click the link field to replace its contents with the clipboard text. Press `Enter` or click the add button to add the video. |
| Click another participant in `Users` | Send a private desktop alert when the server and recipient support Yucha alerts. Sound follows desktop notification settings. Standard Syncplay servers ignore the click. |
| Share icon | Send the current YouTube link to the room. Joining or reconnecting does not import the room’s previous video. A newly shared link opens paused if your playlist is empty. Otherwise it goes into the playlist and leaves playback unchanged. If someone in the room is already watching it, playback joins them at their position. |
| `Space` | In a connected room, mark yourself ready first; once ready, toggle playback. Outside a room, toggle playback. |
| `Right Click` on main video / playback button | Toggle playback. |
| `Right Click` on Picture-in-Picture | Open the KDE window menu, including `Keep Above`. |
| Physical `P` key / minimize with media open | Move the video into a separate frameless window. Drag the video to move it; drag any edge or corner to resize it. Controls appear on hover and remain visible for three seconds. Press `P`, double-click the video, use the up-arrow button, or close the small window to return. Playback and the room connection continue. |
| Click / drag the PiP progress thumb | Seek to that position. |
| `Double Click` | Toggle fullscreen outside Picture-in-Picture. |
| Left-drag the video, the bare background of the empty player or the title area | Move the window and hide the side panel. |
| Drag the Settings heading | Move the whole player window. Tabs and window buttons keep their own actions. |
| `Left` / `Right` | Seek backward / forward by 5 seconds. |
| `Up` / `Down` / wheel over video | Adjust volume and unmute. The volume display follows your horizontal or vertical preference. |
| Speaker icon | Open a vertical slider with the current level and a mute button. Left-click anywhere outside to close it. |
| Physical `M` / `R` keys | Toggle mute / cycle repeat: episode, playlist, off. |
| `Enter` | Open chat and press again to send. The side panel keeps the last 300 chat messages and room notices. Each message starts with the sender’s name on the same line. |
| Tracks icon / quality label | Choose subtitles, audio or YouTube quality. Track labels show the language and identify originals, automated tracks, dubs and translations when known. |
| `Settings` → `General` → `YouTube quality` | Set the initial quality from `480p` to `4K`; default `720p`. New videos use the best available quality up to this limit. Manual quality selection applies to the current video. |
| `Settings` → `Room` | Click a room card to edit it or add another room. Save without joining or choose Connect. The editor closes after the server confirms the connection. |
| `Connect` / `Disconnect` on a room card | Switch to a saved room or leave it. The player remembers the last successful connection on restart. Disconnect disables automatic joining and keeps the room saved. |
| `Settings` → `Room` → `YouTube` → `Configure` | Select a browser profile or a Netscape `cookies.txt` file. Click `Import` to check for YouTube account cookies or `Clear cookies` to forget your choice. |
| `Settings` → `Room` → `Proxy` → `Configure` | Choose a protocol and enter the server and port or paste the proxy URL in the server field. For Xray and sing-box, switch between a link and JSON without losing the other input. |
| `Settings` → `Theme` → `Subtitles` | Choose an installed font, size and color. |
| `Left Click` / `Right Click` on a playlist item | Play from the beginning / remove the item. |
| Fullscreen screen edge | Toggle the side panel. |

In a floating window, opening a file or YouTube link adjusts the window to the video proportions while keeping roughly the same area where space permits. Maximized windows and fullscreen stay as they are. Cards, panels and controls keep their own mouse actions. Settings → About links to the six main components. Hover over a name for version and license details when available.

Player shortcuts do not interrupt text entry. Picture-in-Picture requests an always-on-top window; on native Wayland, use the window manager's `Keep Above` command if it does not support this request. The YouTube and proxy dialogs save independently of the appearance preview.

With the built-in proxy off, YouTube and update checks use the first available manual proxy from the environment, GNOME or KDE. The player reads these settings at startup and when you save proxy settings. System proxies do not apply to room connections.

**YouTube access**

Yucha gives the initial lookup 40 seconds. If it times out or returns no playable tracks, the player can open the same video through its built-in mpv integration with the bundled yt-dlp. It keeps your quality limit, subtitle languages, proxy and login. An explicit access refusal or rate limit stops automatic retries.

If YouTube asks for sign-in or refuses the video or audio, choose a profile or file and click `Import`. When it finds account cookies, Yucha retries the selected video once. If playback had already started, Yucha requests the last position and selected audio language and keeps the pause state and subtitles. `Open in browser` links to the same point on YouTube. Cancelling leaves the video in the playlist.

After you import a profile or file, Yucha uses that session first for videos you open, including a new room link that opens in an empty playlist. The bundled yt-dlp gets a temporary copy of your YouTube cookies for that video. Changes made by yt-dlp never overwrite the profile or file. Account credentials stay on YouTube. Media servers receive only the stream requests. If the saved profile is missing or expired, Yucha can still open public videos as a guest. If the playlist already contains a video, Yucha prepares incoming links as a guest until you open them. Other participants never receive your cookies.

- Choose an accessible Firefox, Chrome, Chromium, Brave or Edge profile. Yucha also looks for portable profiles beside browser AppImages without launching the browser. Chrome and related browsers may need access to the desktop keyring.
- For Opera, Vivaldi or a profile Yucha cannot read, use `Choose cookies.txt` and select your own YouTube cookies file in Netscape format. This also works when the Flatpak sandbox hides your browser profile. Keep the file private.

When you click `Import`, Yucha checks for account cookies locally. It saves a private copy of the YouTube cookies from either source in its configuration folder. Once the import succeeds you can move or delete the exported file. To use newer cookies, import them again. YouTube checks session validity when you open a video. If your session expires, sign in again or select an updated file, then click `Import` and reopen the video.

Yucha can still read profile selections and file paths from earlier versions. If an earlier version only saved the path, import the file again before deleting it. `Clear cookies` forgets the selection and deletes any old copy stored by Yucha. Your browser profile and the file you chose stay intact.

**Rooms and player settings**

Each saved room keeps its own credentials in the local configuration. Room changes take effect immediately. Cancelling an appearance preview leaves those changes intact. Click the room name to open Room. Right-click the side panel header to reset its position after dragging. Drag the inner edge to adjust its width.

If a file manager cannot pass a dropped file to Flatpak, open it with `Ctrl+O` using the system file picker.

In `About`, check for updates, toggle automatic checks or enable the `Dev` tab. Save `Debug mode` in `Dev` to keep the last 512 connection and playback events in memory. Use `Save log` to export them. For slow YouTube startup, the `yt-dlp opening` line shows total lookup time after submission and an estimate of time spent running QuickJS-NG within it. Other requests appear separately. For up to 16 observed runs per lookup, the log shows when each started relative to submission, how long it lasted and, where available, time on the CPU, time waiting for the CPU and the amount of data read. Overlapping runs count once in the total. Very short runs may fall between samples. If the system hides process information, the report marks the timing unavailable. Turning debug mode off clears the in-memory log. Resetting `Dev` also clears advanced synchronization and display overrides while preserving ordinary appearance settings.

</details>

---

## Installation & Usage

### Architecture & Format Support

| Format | `x86_64` | `arm64` |
| --- | :---: | :---: |
| `AppImage` | ✅ | ❌ |
| `Flatpak` | ✅ | ❌ |

| Format | Native Wayland | Native X11 |
| --- | :---: | :---: |
| `AppImage` | ✅ | ✅ |
| `Flatpak` | ✅ | ✅ |

### Release Scheme

Feature releases use `X.Y.0`. Weekly automated dependency and security releases use `X.Y.Z` with `Z > 0` and are scheduled for Fridays at 20:00 Moscow time. See the [latest stable release](https://github.com/yrmuq/yucha/releases/latest) and the [release history](https://github.com/yrmuq/yucha/releases).

### AppImage

Download `Yucha-x86_64.AppImage` and import it into [Gear Lever](https://flathub.org/apps/it.mijorus.gearlever). Its embedded update information points Gear Lever to the stable `.zsync` file. The AppImage requires `glibc 2.43` or newer, working OpenGL graphics drivers, and the system libraries for JACK, PipeWire and libusb 1.0. Ubuntu 26.04 and Fedora 45 are the CI smoke-test targets.

<details>
<summary>Terminal launch and systems without FUSE</summary>

```sh
chmod +x Yucha-x86_64.AppImage
./Yucha-x86_64.AppImage
```

If FUSE is unavailable, run `./Yucha-x86_64.AppImage --appimage-extract-and-run`.

</details>

### Flatpak

Open [the Yucha Flatpak installer](https://github.com/yrmuq/yucha/releases/latest/download/Yucha.flatpakref) from GitHub Releases to install the app and add its signed GitHub Pages remote. Update it with `flatpak update` or a software manager such as [Warehouse](https://flathub.org/apps/io.github.flattool.Warehouse). The standalone `Yucha-x86_64.flatpak` bundle also uses this remote for updates.

---

## License & Attribution

yucha is distributed under `GPL-3.0-or-later`. See the [license](LICENSE), [third-party notices](NOTICE), and [bundled component information](packaging/appimage/BUNDLED.txt).

| Component | Upstream | License | Integration Details |
| --- | --- | --- | --- |
| `libmpv` | [mpv-player/mpv](https://github.com/mpv-player/mpv) | `GPL-2.0-or-later` | Copied from the build machine. `third_party/mpv` is not built or shipped. |
| `Syncplay` | [Syncplay/syncplay](https://github.com/Syncplay/syncplay) | `Apache-2.0` and upstream component notices | Protocol reference and preserved source snapshot. |
| `egui` and `eframe` | [emilk/egui](https://github.com/emilk/egui) | `MIT OR Apache-2.0` | Native window and interface. |
| `yt-dlp` 2026.12.12 | [yt-dlp/yt-dlp](https://github.com/yt-dlp/yt-dlp/releases/tag/2026.12.12) | Unlicense and bundled component licenses | YouTube links, metadata and track selection. |
| `QuickJS-NG` 0.19.0 | [quickjs-ng/quickjs](https://github.com/quickjs-ng/quickjs/releases/tag/v0.19.0) | MIT | JavaScript runtime used by yt-dlp. |
| `cookie-scoop` 0.3.0 | [jimmystridh/cookie-scoop](https://github.com/jimmystridh/cookie-scoop) | `MIT` | Reads YouTube cookies from the browser profile you select. |

*Copyright (C) 2026 yrmuq.*
