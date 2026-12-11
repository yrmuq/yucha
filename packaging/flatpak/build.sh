#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/../.."
test "$(uname -m)" = x86_64
runtime=26.08
app=org.yqhome.yucha
branch="${1:?test or stable}"
prefix=packaging/flatpak
sudo apt-get update -qq
sudo apt-get install -y --no-install-recommends flatpak weston xvfb xauth x11-utils dbus-daemon
flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak install --user --noninteractive flathub "org.freedesktop.Platform/x86_64/$runtime"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
flatpak build-init --arch=x86_64 "$work/app" "$app" org.freedesktop.Platform org.freedesktop.Platform "$runtime"
mkdir -p "$work/app/files/lib" "$work/app/files/bin" "$work/app/files/share/applications" \
    "$work/app/files/share/icons/hicolor/256x256/apps"
cp -a packaging/appimage/build/AppDir "$work/app/files/lib/yucha"
printf '#!/bin/sh\nexec /app/lib/yucha/AppRun "$@"\n' > "$work/app/files/bin/yucha"
chmod +x "$work/app/files/bin/yucha"
cp packaging/appimage/yucha.png "$work/app/files/share/icons/hicolor/256x256/apps/$app.png"
sed "s/^Icon=.*/Icon=$app/; s/^Exec=.*/Exec=yucha %F/" packaging/appimage/yucha.desktop \
    > "$work/app/files/share/applications/$app.desktop"
flatpak build-finish "$work/app" --command=yucha --share=network --share=ipc --device=dri \
    --socket=wayland --socket=fallback-x11 --socket=pulseaudio --filesystem=xdg-videos:ro
flatpak build-export --arch=x86_64 "$work/repo" "$work/app" "$branch"
flatpak build-bundle --arch=x86_64 --runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo \
    "$work/repo" "$work/test.flatpak" "$app" "$branch"
flatpak install --user --noninteractive "$work/test.flatpak"
printf '#!/bin/sh\nexec flatpak run --user --env=QT_QPA_PLATFORM="$QT_QPA_PLATFORM" --env=WAYLAND_DEBUG="${WAYLAND_DEBUG:-}" %s//%s "$@"\n' "$app" "$branch" > "$work/launch"
chmod +x "$work/launch"
xvfb-run -a dbus-run-session -- bash packaging/appimage/smoke.sh "$work/launch" x11
dbus-run-session -- bash packaging/appimage/smoke.sh "$work/launch" wayland
if [[ "$branch" == stable ]]; then
    tar -C "$work" -cf flatpak-stage.tar app
else
    mv "$work/test.flatpak" dist/Yucha-x86_64.flatpak
fi
