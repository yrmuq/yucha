#!/bin/sh
set -eu
ARCH=${1:?architecture required}
CHANNEL=${2:?channel required}
case "$ARCH" in x86_64) ;; *) echo "Unsupported architecture: $ARCH" >&2; exit 1 ;; esac
case "$CHANNEL" in stable|test) ;; *) echo "Unknown channel: $CHANNEL" >&2; exit 1 ;; esac

sh packaging/install-deps.sh
YUCHA_APPDIR_ONLY=1 CHANNEL="$CHANNEL" sh packaging/appimage/build.sh

manifest=packaging/flatpak/org.yqhome.yucha.json
if [ -n "${FREEDESKTOP_RUNTIME:-}" ]; then
    jq --arg version "$FREEDESKTOP_RUNTIME" '."runtime-version" = $version' "$manifest" > "$manifest.tmp"
    mv "$manifest.tmp" "$manifest"
fi
runtime=$(jq -er '."runtime-version"' "$manifest")
flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak install --user --noninteractive --arch="$ARCH" flathub \
    "org.freedesktop.Sdk//$runtime" "org.freedesktop.Platform//$runtime"
flatpak update --user --noninteractive "org.freedesktop.Sdk//$runtime" "org.freedesktop.Platform//$runtime" || true

mkdir -p dist
flatpak-builder --user --arch="$ARCH" --force-clean --disable-rofiles-fuse \
    --default-branch="$CHANNEL" --repo=flatpak-repo \
    "flatpak-build/$ARCH" "$manifest"
flatpak build-bundle --runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo \
    flatpak-repo "dist/Yucha-$ARCH.flatpak" org.yqhome.yucha "$CHANNEL" --arch="$ARCH"
rm -rf "flatpak-build/$ARCH"
