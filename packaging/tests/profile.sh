#!/bin/sh
# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
set -eu

binary=${1:?executable required}
channel=${2:?channel required}
version=${3:?version required}
case "$channel" in
    stable) label=yucha; profile=yucha; other=yucha-dev ;;
    dev|test|draft) label='yucha dev'; profile=yucha-dev; other=yucha ;;
    *) exit 1 ;;
esac

home=$(mktemp -d)
trap 'rm -rf "$home"' EXIT
export HOME="$home" XDG_CONFIG_HOME="$home/config" XDG_DATA_HOME="$home/data" \
    XDG_CACHE_HOME="$home/cache" XDG_RUNTIME_DIR="$home/run"
mkdir -m 700 -p "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME/$other"
printf '%s\n' '{"appearance":{"language":"English","materialYou":true}}' > "$home/baseline"
cp "$home/baseline" "$XDG_CONFIG_HOME/$other/config.json"
unset DISPLAY WAYLAND_DISPLAY
test "$(timeout 15s "$binary" --version)" = "$label $version"
if [ "$(basename "$binary")" = AppRun ]; then
    timeout 30s "$binary" --yt-dlp-version
fi
timeout 30s "$binary" --self-test
test -d "$XDG_CONFIG_HOME/$profile"
test -d "$XDG_RUNTIME_DIR/$profile"
test ! -e "$XDG_RUNTIME_DIR/$other"
test ! -e "$XDG_DATA_HOME/$other"
test ! -e "$XDG_CACHE_HOME/$other"
cmp "$home/baseline" "$XDG_CONFIG_HOME/$other/config.json"
