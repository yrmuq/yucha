#!/bin/bash
# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
set -euo pipefail

image="$(realpath "${1:?AppImage}")"
mode="${2:?platform}"
scratch="$(mktemp -d)"
trap 'jobs -pr | xargs -r kill 2>/dev/null || true; rm -rf "$scratch"' EXIT
export XDG_RUNTIME_DIR="$scratch/runtime" XDG_CONFIG_HOME="$scratch/config" APPIMAGE_EXTRACT_AND_RUN=1
export LIBGL_ALWAYS_SOFTWARE=1
mkdir -m 700 "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME"

case "$mode" in
    x11)
        unset WAYLAND_DISPLAY
        export XDG_SESSION_TYPE=x11 QT_QPA_PLATFORM=xcb
        "$image" > "$scratch/yucha.log" 2>&1 &
        app=$!
        for _ in {1..120}; do
            kill -0 "$app" 2>/dev/null || break
            window="$(xwininfo -root -tree | awk 'tolower($0) ~ /"yucha/ { print $1; exit }')"
            if [[ -n "$window" ]] && xwininfo -id "$window" | grep -q 'Map State: IsViewable'; then
                if [[ -n "${YUCHA_SCREENSHOT:-}" ]]; then
                    import -window "$window" "$YUCHA_SCREENSHOT"
                fi
                exit 0
            fi
            sleep .25
        done
        ;;
    wayland)
        unset DISPLAY
        export WAYLAND_DISPLAY=yucha-weston XDG_SESSION_TYPE=wayland QT_QPA_PLATFORM=wayland
        weston --backend=headless-backend.so --use-gl --socket="$WAYLAND_DISPLAY" --idle-time=0 \
            > "$scratch/weston.log" 2>&1 &
        for _ in {1..80}; do
            [[ ! -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]] || break
            sleep .25
        done
        WAYLAND_DEBUG=client "$image" > "$scratch/yucha.log" 2>&1 &
        app=$!
        for _ in {1..120}; do
            kill -0 "$app" 2>/dev/null || break
            if grep -q 'xdg_toplevel@.*set_app_id("yucha")' "$scratch/yucha.log" &&
                    grep -q 'wl_surface@.*attach(wl_buffer@' "$scratch/yucha.log"; then
                exit 0
            fi
            sleep .25
        done
        cat "$scratch/weston.log"
        ;;
    *) exit 2 ;;
esac
tail -n 100 "$scratch/yucha.log"
echo "The AppImage did not map a native $mode window" >&2
exit 1
