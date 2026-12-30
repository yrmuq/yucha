#!/bin/sh
# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
set -eu

ARCH=${1:?architecture required}
CHANNEL=${2:?channel required}
case "$ARCH" in x86_64) ;; *) echo "Unsupported architecture: $ARCH" >&2; exit 1 ;; esac
case "$CHANNEL" in
    stable) app=org.yqhome.yucha ;;
    test) app=org.yqhome.yucha.Devel ;;
    *) echo "Unknown channel: $CHANNEL" >&2; exit 1 ;;
esac

base=packaging/flatpak/org.yqhome.yucha.json
manifest=$(mktemp --suffix=.json packaging/flatpak/yucha-XXXXXXXX)
trap 'rm -f "$manifest"' EXIT
runtime=${FREEDESKTOP_RUNTIME:-$(jq -er '."runtime-version"' "$base")}
jq --arg app "$app" --arg runtime "$runtime" '
    ."app-id" = $app |
    ."runtime-version" = $runtime |
    .modules[0]."build-commands" |= map(gsub("org[.]yqhome[.]yucha"; $app))
' "$base" > "$manifest"

flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak install --user --noninteractive --arch="$ARCH" flathub \
    "org.freedesktop.Sdk//$runtime" "org.freedesktop.Platform//$runtime"
flatpak update --user --noninteractive "org.freedesktop.Sdk//$runtime" "org.freedesktop.Platform//$runtime"

platform=$(flatpak info --user --arch="$ARCH" --show-location "org.freedesktop.Platform//$runtime")
YUCHA_FLATPAK_RUNTIME="$platform/files" YUCHA_APPDIR_ONLY=1 CHANNEL="$CHANNEL" sh packaging/appimage/build.sh
mkdir -p dist
flatpak-builder --user --arch="$ARCH" --force-clean --disable-rofiles-fuse \
    --default-branch="$CHANNEL" --repo=flatpak-repo \
    "flatpak-build/$ARCH" "$manifest"
flatpak build-bundle --runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo \
    flatpak-repo "dist/Yucha-$ARCH.flatpak" "$app" "$CHANNEL" --arch="$ARCH"
rm -rf "flatpak-build/$ARCH"
