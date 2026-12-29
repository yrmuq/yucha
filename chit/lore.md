# lore

## Protected Areas
- Retain the historical allocations in `.github/allocated-versions.txt` so retired releases cannot cause version reuse.
- Treat `third_party/mpv` and `third_party/syncplay` as upstream snapshots; do not edit them without an explicit request to update those trees.
- Ship the native Rust desktop with libmpv. Keep the Qt and Python compatibility fixtures out of AppImage and Flatpak.

## Required Behavior
- Keep the dev profile separate from stable so testing cannot change the viewer’s room, session or preferences.
- Apply remote play, pause and seek corrections locally without reporting them as new user actions to avoid feedback loops.
- Treat the initial shared playlist on join, room change or reconnect as history. Only a fresh share may add a room video. Open the first added playlist item paused. Later additions, including links shared by room participants, must leave current playback unchanged.
- Start a new YouTube video at zero unless another viewer in the room is watching the same video. Syncplay can retain the previous video's position past the end of the new one.
- Use a saved session first for videos the viewer adds or opens, including a fresh share in an empty playlist. Check the session on the watch page itself. Prepare queued room links anonymously until opened.
- When YouTube requires sign-in or refuses media, offer the chooser only for the current video. Retry that video once after successful import on the same connection. Preserve the position and pause state after an interruption. Only the external browser link may include the time. Never prompt for background lookups.
- Check for YouTube account cookies locally on import and warn if absent. Save a private copy of the YouTube cookies from either the browser profile or the selected Netscape file. Keep account data out of room messages and media requests. Read older selections and imported sessions. Clearing access removes the reference and any copy held by Yucha while preserving the original profile and user-selected file.
- Use only the bundled yt-dlp and QuickJS-NG for YouTube extraction. Mirror the v0.18.1 quality, subtitle, proxy, concurrency and retry settings. Ignore system yt-dlp configuration and plugins. Pass YouTube cookies from an explicitly selected session in a disposable private file. Never write back to the profile or source file. Reject mismatched video IDs and respect access refusals. Record yt-dlp timing, warnings, route type and cache events as fixed labels.
- Prefer separate video and audio within the quality limit, then a combined stream. Keep manual quality changes exact. Prefer complete tracks to known truncated ones within the quality limit. As in v0.18.1, read up to two blocks at once for tracks up to 25 MiB and three for larger ones. Allow at most six simultaneous downloads across all tracks. For active playback, try another direct encoding after a 550 ms delay if the header has not arrived. Allow a second segmented rendition after 1.5 seconds, sharing four download slots across renditions. Keep responsive tracks, cancel unused probes and stop on rate limits. Keep background preparation sequential within each track.
- Keep requested audio when switching or resuming. Offer authored and automatic subtitles in English and the system language. Load only the chosen subtitles. Keep chapter marks available in the main window and Picture-in-Picture.
- Cache validated formats before preparing media. Keep guest and signed results separate. Invalidate cached URLs when the imported cookie file changes or the media lifetime ends. Allow 15 seconds for startup before reusing a link. Only use unencrypted on-demand HLS and static DASH from the verified response. Never send account cookies to a media server.
- Feed the normal mpv path locally generated segment lists. After a failed 40-second lookup, allow the built-in hook only for a canonical YouTube video, with a 45-second handoff deadline and the same route and account. Never hand off denials or rate limits. Keep local files isolated from network references. Download up to four parts in parallel within the shared six-request limit. Never seek to zero on initial load because it can skip the first segment.
- Match the Wayland launcher name to the current channel. Send the main window icon directly where supported and keep the launcher ID as the fallback.
- Stream YouTube data as it arrives and resume at the first missing byte after a short interruption so a slow request cannot hold back already downloaded data.
- Give seeks priority over speculative downloads to avoid waiting on abandoned ranges. Start preparation on local addition with the chosen login. Start yt-dlp on opening the link dialog without a URL, cookies or proxy details. Expire the idle process after 30 seconds. Give playback priority over background lookups. Join an existing lookup on play and retain warm media for the next playlist item. Keep cached sources separate by proxy and profile. Retry transient preparation failures after 10 and 30 seconds.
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
- Keep diagnostics opt-in and in memory until explicit export. During a yt-dlp lookup, sample its own QuickJS children every 25 ms and count overlapping time once. Report each lookup separately. Distinguish wall time from CPU usage, queue time and bytes read for each observed run. Keep process IDs out of the report. Distinguish missing process information from no observed JavaScript. Never record chat, names, credentials, file paths or URLs.
- Let the viewer drag the player by the video or bare background with the left mouse button. Keep the cup, buttons, panels and notices out of the drag area. Hide the side panel when a window drag begins from the video, background or title area.
- On opening a file or link, fit the floating window to the display aspect including rotation, preserving the area where possible. Skip maximized, fullscreen and Picture-in-Picture windows.
- Keep the speaker button's panel vertical, center all three controls and dismiss it on any outside left click. Use the horizontal or vertical preference for the temporary volume display on wheel and arrow-key changes. Keep the level, mute toggle and slider available in both.
- Use medium weight for regular panel text and bold names in the upper left cards. Keep room notices alongside messages in the side panel. Lay out the sender and chat text in one paragraph. List subtitles above audio and show track type only when the metadata identifies it.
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
