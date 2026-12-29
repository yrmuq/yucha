# lore

## Protected Areas
- Retain the historical allocations in `.github/allocated-versions.txt` so retired releases cannot cause version reuse.
- Treat `third_party/mpv` and `third_party/syncplay` as upstream snapshots; do not edit them without an explicit request to update those trees.
- Ship the native Rust desktop with libmpv. Keep the Qt and Python compatibility fixtures out of AppImage and Flatpak.

## Required Behavior
- Keep the dev profile separate from stable so testing cannot change the viewer’s room, session or preferences.
- Apply remote play, pause and seek corrections locally without reporting them as new user actions to avoid feedback loops.
- Open the first added playlist item paused. Later additions, including links shared by room participants, must leave current playback unchanged.
- Start a new YouTube video at zero unless another viewer in the room is watching the same video. Syncplay can retain the previous video's position past the end of the new one.
- Use a saved session first for videos the viewer adds or explicitly selects. Check the session on the watch page itself. Preparation and automatically opened room links are anonymous. Room activity must never trigger signed-in requests on its own.
- When YouTube requires sign-in or refuses media, offer the chooser only for a locally selected video. Retry that video once after successful import on the same connection. Preserve the position and pause state after an interruption. Only the external browser link may include the time. Never prompt for queued or automatically received links.
- Verify YouTube sign-in online through the playback proxy before saving a reference to the selected browser profile or Netscape `cookies.txt` file. Keep account data out of room messages and media requests. Read older selections and imported sessions. Clearing access removes the reference and any legacy copy held by Yucha while preserving the original profile and user-selected file.
- Use the native YouTube client for guest requests, watch pages and verified sessions. Confirm sign-in from structured YouTube responses. Use the yt-dlp guest client list for public playback. Only use the signed TV and web pair when the verified session includes both login information and a supported session cookie. Keep the selected account and channel consistent across requests. Send cookies only to the fixed YouTube origin, disable redirects and isolate the media connection. Run only the bundled scanner in QuickJS-NG and pass page data as a string. Read the player build number from page configuration or the public player script without executing the downloaded code. Combine player responses only when each allows playback and identifies the exact video. Respect explicit refusals and sign-outs. Keep an earlier delivery failure visible if the account response cannot be read.
- Prefer separate video and audio within the quality limit, then a combined stream. Keep manual quality changes exact. Prefer complete tracks to known truncated ones within the quality limit. As in v0.18.1, read up to two blocks at once for tracks up to 25 MiB and three for larger ones. Allow at most six simultaneous downloads across all tracks.
- Keep requested audio when switching or resuming. Offer authored and automatic subtitles in English and the system language. Load only the chosen subtitles. Keep chapter marks available in the main window and Picture-in-Picture.
- Cache validated formats before preparing media. Keep guest and signed results separate. Invalidate cached URLs when the imported cookie file changes or the media lifetime ends. Allow 15 seconds for startup before reusing a link. Only use unencrypted on-demand HLS and static DASH from the verified response. Never send account cookies to a media server.
- Give mpv only locally generated segment lists. Keep local files isolated from network references. Download up to four parts in parallel within the shared six-request limit. Never seek to zero on initial load because it can skip the first segment.
- Match the Wayland launcher name to the current channel. Send the main window icon directly where supported and keep the launcher ID as the fallback.
- Stream YouTube data as it arrives and resume at the first missing byte after a short interruption so a slow request cannot hold back already downloaded data.
- Give seeks priority over speculative downloads to avoid waiting on abandoned ranges. Prepare only the next playlist item when playback has enough data, without opening a browser session. Keep cached sources separate by proxy and profile. Retry transient preparation failures after 10 and 30 seconds.
- Start on valid media headers and fetch the next range in parallel. Treat late refusals on active tracks as delivery errors. Reuse metadata immediately. Treat prepared media as ready only after the first two blocks are available. Try alternate YouTube encodings independently. Only a new video may fall back to a lower resolution. Keep the chosen language and stop retries on a rate limit.
- Keep the YouTube source and position through a decoder error. Try one recovery per interruption at the same quality, language and pause state. Prefer a valid alternate encoding from the same session and leave time for a backup if startup stalls. Allow another recovery after 15 seconds of steady playback.
- Apply system proxy settings only to YouTube and update checks when the app proxy is off. Keep the local media connection on loopback.
- Load only the chosen YouTube audio and subtitles to avoid competing with playback for bandwidth.
- Keep the viewer’s position, pause state and language choices across quality changes to avoid disrupting synchronized playback.
- If an enabled proxy fails, block YouTube and update requests to avoid silently switching to a direct connection. Apply this to Syncplay only when room traffic is routed through that proxy.
- Send private attention alerts only when the server and recipient both advertise support. Clicking other users must leave the panel open and remain inert on standard Syncplay servers.
- In a connected room, Space marks an unready user ready without directly toggling playback; once ready, Space toggles playback.
- Preserve all saved rooms when resetting general settings. Room changes and resets save independently of appearance previews. Wait for server confirmation before changing the startup room. Disconnect keeps the profile and disables auto-join.
- Save only explicit Dev overrides; opening Dev must not seed its defaults, and resetting Dev clears its overrides and advanced synchronization switches while preserving ordinary appearance settings.
- Keep diagnostics opt-in and in memory until explicit export. Never record chat, names, credentials, file paths or URLs.
- Center the empty player's cup and buttons on the entire window so toggling the side panel never moves the targets.
- Align UI glyph origins to whole pixels while preserving their outlines so curves and stems keep a consistent weight.
- Keep status cards at their natural width within the available space during playback. Move notices below the cards when necessary so opening the side panel does not truncate names prematurely.
- Align names and status markers across the missing-file and readiness cards so different nickname lengths never shift individual icons.
- Keep readiness dots green for ready and red for unready in both participant views so custom accents and wallpaper themes cannot reverse their meaning.
- Preserve manual side-panel placement until reset from the header context menu, dragging is disabled, or the app restarts. Movement must respect the bottom controls.
- Detach the same video widget into a separate frameless Picture-in-Picture window; keep the main window usable, preserve playback and room connection, and show its controls immediately on return.
- Keep Material You independent of the selected theme so turning it off restores the viewer’s manual colors. Use the chosen image or sample the active desktop wallpaper. Never substitute a desktop accent when the wallpaper is unavailable.
- Preserve the invisible player title drag area. Moving the Settings heading moves the whole player, while tabs and window controls keep their own actions. Round floating windows only.

## External Compatibility Constraints
- KDE's `Window Operations Menu` action targets the active window; activate PiP before invoking that untranslated KGlobalAccel action.
- Route Syncplay playback corrections to the same embedded libmpv instance, including while Picture-in-Picture is active.
- Keep libmpv loaded until process exit. Its script threads can still be returning after the last client shuts down.
- Compare local room media by size and duration, and YouTube media by canonical watch URL; direct expiring stream URLs must not become shared file identities.
- Preserve the intentional ability to connect without TLS; if the certificate bundle cannot load, warn about the unencrypted connection and still connect.
