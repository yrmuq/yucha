# lore

## Protected Areas
- Retain the historical allocations in `.github/allocated-versions.txt` so retired releases cannot cause version reuse.
- Treat `third_party/mpv` and `third_party/syncplay` as upstream snapshots; do not edit them without an explicit request to update those trees.
- Keep Qt limited to `PySide6_Essentials`; do not introduce add-ons, WebEngine, or PDF modules.

## Required Behavior
- Keep the dev profile separate from stable so testing cannot change the viewer’s room, session or preferences.
- Apply remote play, pause and seek corrections locally without reporting them as new user actions to avoid feedback loops.
- Open the first added playlist item paused. Later additions, including links shared by room participants, must leave current playback unchanged.
- If an enabled proxy fails, block YouTube and update requests to avoid silently switching to a direct connection. Apply this to Syncplay only when room traffic is routed through that proxy.
- In a connected room, Space marks an unready user ready without directly toggling playback; once ready, Space toggles playback.
- Preserve room credentials when resetting general settings; both Reset buttons save immediately and Cancel does not undo them.
- Save only explicit Dev overrides; opening Dev must not seed its defaults, and resetting Dev clears its overrides and advanced synchronization switches while preserving ordinary appearance settings.
- Preserve manual side-panel placement until its reset arrow is used, dragging is disabled, or the app restarts; movement must respect the bottom controls.
- Detach the same video widget into a separate frameless Picture-in-Picture window; keep the main window usable, preserve playback and room connection, and show its controls immediately on return.
- Keep Material You independent of the light, dark or system preference so turning it off restores the viewer’s manual colors. A custom image takes precedence over wallpaper changes.

## External Compatibility Constraints
- KDE's `Window Operations Menu` action targets the active window; activate PiP before invoking that untranslated KGlobalAccel action.
- Syncplay must attach to the embedded libmpv socket; its mpv version probe must report the bundled library version without starting another player.
- Compare local room media by size and duration, and YouTube media by canonical watch URL; direct expiring stream URLs must not become shared file identities.
- Preserve the intentional ability to connect without TLS; if the certificate bundle cannot load, warn about the unencrypted connection and still connect.
