# Application error codes

| Code | Meaning / Cause |
| --- | --- |
| YUCHA-45 | Room port is outside the range 1–65535 or is invalid. |
| YUCHA-46 | Required room connection settings are missing. |
| YUCHA-47 | The video engine could not initialize. |
| YUCHA-48 | The initialized video engine stopped with an error. |
| YUCHA-49 | The TLS certificate bundle could not be loaded. The room connection continues without encryption. |
| YUCHA-132 | The selected browser profile contains no YouTube cookies. |
| YUCHA-133 | Yucha cannot read the selected browser profile or cookies file. Choose an accessible profile or a Netscape `cookies.txt` file. |
| YUCHA-138 | The imported YouTube cookies could not be written. |
| YUCHA-139 | The selected browser profile was not found. |
| YUCHA-142 | Imported YouTube cookies do not include an account session. |
| YUCHA-161 | YouTube rejected the saved session. |
| YUCHA-165 | The locally stored YouTube cookies could not be removed. |
| YUCHA-166 | The room synchronization loop could not process a network event. |
| YUCHA-167 | The GitHub Releases request failed or returned an invalid response. |
| YUCHA-168 | The settings export could not be written to the selected file. |
| YUCHA-171 | The desktop file transfer portal returned no accessible paths for the drop. |
| YUCHA-172 | A video selected to complete a drop is missing or unreadable. |
| YUCHA-173 | The YouTube stream extractor failed to resolve the video. |
| YUCHA-174 | The selected proxy core binary could not be found or executed. |
| YUCHA-175 | The proxy share link or JSON configuration is invalid or unsupported. |
| YUCHA-176 | Downloading the proxy core release failed or failed checksum verification. |
| YUCHA-177 | The proxy failed to start or accept local connections. |
| YUCHA-200 | The diagnostic log report could not be saved in the selected directory. |
| YUCHA-204 | The room connection is unavailable or the video could not be sent. |
| YUCHA-205 | The running instance did not acknowledge a file handoff or the listener could not start. |
| YUCHA-206 | The embedded video player rejected the file load command. |
| YUCHA-300 | The connection to the Syncplay server failed or was closed. |
| YUCHA-301 | The Syncplay connection attempt or room response timed out. |
| YUCHA-302 | Room encryption negotiation failed or the peer certificate was rejected. |
| YUCHA-303 | The proxy refused the tunnel or did not accept its credentials. |
| YUCHA-304 | An outgoing room message exceeds the server line limit. |
| YUCHA-305 | The server sent an invalid, incomplete or oversized protocol message. |
| YUCHA-306 | The server rejected a login or command. |
| YUCHA-307 | The shared link or playlist is invalid or too large. |
| YUCHA-308 | A synchronization threshold or time offset is not a finite number. |
| YUCHA-309 | Chat is unavailable in this room or the message cannot be sent. |
| YUCHA-310 | The server does not support this action or the user lacks permission. |
| YUCHA-9103 | The selected palette image cannot be opened, decoded or sampled. |
| YUCHA-9104 | The active wallpaper could not be located or decoded. Choose an image in Theme. |
| YUCHA-9105 | The native settings file could not be saved. |
| YUCHA-9106 | The media library could not be loaded or initialized. |
| YUCHA-9107 | The local file was unavailable or failed to play. |
| YUCHA-9108 | The embedded player rejected a playback or track command. |
| YUCHA-9122 | The native player could not safely read the profile. |
| YUCHA-9123 | The room command queue was closed or full. |
| YUCHA-9124 | A required room proxy was unavailable or its configuration was unreadable. |
| YUCHA-9132 | The desktop file picker could not be started. |
| YUCHA-9134 | The native window could not open. |
| YUCHA-9301 | The link does not identify a YouTube video. |
| YUCHA-9302 | YouTube did not return a playable stream. |
| YUCHA-9304 | Yucha could not verify your YouTube sign-in. Sign in again in the selected browser profile or choose an updated cookies file, then click `Import` under `Settings` → `Room` → `YouTube`. |
| YUCHA-9305 | Video or audio delivery failed. |
| YUCHA-9306 | The YouTube request timed out. |
| YUCHA-9308 | Yucha cannot read the proxy settings. Save a valid profile before connecting. |
| YUCHA-9309 | Invalid proxy address or configuration. |
| YUCHA-9310 | The selected proxy is unavailable. Yucha blocks the requested connection. |
| YUCHA-9317 | The selected YouTube subtitles could not be downloaded or opened by the player. Video playback continues. |
| YUCHA-9318 | YouTube could not provide the selected audio or quality. The previous stream remains open. |
| YUCHA-9332 | The combined proxy settings exceed 2 MB. Shorten the saved link or JSON configuration. |
| YUCHA-9344 | Yucha could not save or clear the profile or file reference, or remove an old session copy. Check write access to Yucha’s configuration folder. |
| YUCHA-9346 | Yucha could not open the cookies file chooser. |
| YUCHA-9347 | YouTube did not respond to the sign-in check. Check the connection and proxy settings. |
| YUCHA-9348 | YouTube requires a signed-in viewer for this video or connection. Choose a profile under Room → YouTube. |
| YUCHA-9349 | YouTube requires verification or rejected a signed-in request. Check the account in the browser. |
| YUCHA-9350 | YouTube could not be reached or its service returned a server error. |
| YUCHA-9351 | YouTube rejected the connection or restricted access in the current region. |
| YUCHA-9352 | YouTube temporarily limited requests or asked the player to try again later. |
| YUCHA-9353 | Yucha could not read the YouTube player response or recover a usable direct stream for the selected video. |
| YUCHA-9354 | An automatically opened room link requires sign-in. Select the item yourself to allow account access. |
| YUCHA-9357 | YouTube refused the available video or audio streams. For a manually selected video, try a verified profile or open the link in your browser. |
| YUCHA-9410 | Another saved profile already has the same server, port, username and room. |
| YUCHA-9411 | The server did not confirm the new session or room switch within 20 seconds. |

## Retired codes

| Code | Meaning / Cause |
| --- | --- |
| YUCHA-9303 | Deprecated. An earlier version could not start a second lookup after the initial YouTube request failed. |
| YUCHA-RELEASE-001 | Deprecated. The former dependency prerelease job lacked its tag-publishing credential. |
