# lore

## Protected Areas
- Retain the historical `.github/allocated-versions.txt` ledger, the `deps-week-*` reservations and the `deps-published-*` tags to keep removed prereleases from being allocated or published again.
- Treat `third_party/mpv` and `third_party/syncplay` as upstream snapshots; do not edit them without an explicit request to update those trees.
- Keep Qt limited to `PySide6_Essentials`; do not introduce add-ons, WebEngine, or PDF modules.

## Required Behavior
- Open the first added playlist item paused; later additions must leave current playback unchanged.
- In a connected room, Space marks an unready user ready without directly toggling playback; once ready, Space toggles playback.
- Preserve room credentials when resetting general settings; both Reset buttons save immediately and Cancel does not undo them.
- Save only explicit Dev overrides; opening Dev must not seed its defaults, and resetting Dev clears its overrides and advanced synchronization switches while preserving ordinary appearance settings.
- Preserve manual side-panel placement until its reset arrow is used, dragging is disabled, or the app restarts; movement must respect the bottom controls.
- Detach the same video widget into a separate frameless Picture-in-Picture window; keep the main window usable, preserve playback and room connection, and show its controls immediately on return.
- Keep scrollbars outside their content using the chat's shared EdgeScroll style, including newly created scroll areas.
- Do not publish Flatpak packages anywhere, including dev drafts, until the user explicitly requests it.

## Compatibility Workarounds
- Pair AppImage Fontconfig defaults with the bundled library until compatibility with newer host syntax is verified; Fedora configs use unsupported generic-family syntax, while system and user font directories must remain accessible.
- Build the AppImage on AlmaLinux 10.3 and keep the glibc 2.39 ABI. Use libmpv 0.40 or newer with FFmpeg 7.1, because the Ubuntu 24.04 stack dropped frames on the native Wayland test desktop.

## External Compatibility Constraints
- KDE's `Window Operations Menu` action targets the active window; activate PiP before invoking that untranslated KGlobalAccel action.
- Syncplay must attach to the embedded libmpv socket; its mpv version probe must report the bundled library version without starting another player.
- Compare local room media by size and duration, and YouTube media by canonical watch URL; direct expiring stream URLs must not become shared file identities.
- Preserve the intentional ability to connect without TLS; if the certificate bundle cannot load, warn about the unencrypted connection and still connect.
