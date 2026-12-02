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
            while IFS= read -r window; do
                info="$(xwininfo -id "$window" 2>/dev/null)" || continue
                if ! awk '/Width:/ { wide = $2 >= 320 } /Height:/ { tall = $2 >= 200 }
                          /Map State: IsViewable/ { visible = 1 }
                          END { exit !(wide && tall && visible) }' <<< "$info"; then
                    continue
                fi
                if [[ -n "${YUCHA_SCREENSHOT:-}" ]]; then
                    xdotool mousemove --window "$window" 40 40
                    for _ in {1..12}; do
                        sleep .4
                        import -window "$window" "$YUCHA_SCREENSHOT"
                        colors="$(identify -format '%k' "$YUCHA_SCREENSHOT")"
                        if (( colors > 32 )); then
                            break
                        fi
                    done
                    if (( colors <= 32 )); then
                        echo "The X11 window mapped without a visible interface" >&2
                        exit 1
                    fi
                fi
                echo "Verified native X11 startup"
                exit 0
            done < <(xwininfo -root -tree | awk '$1 ~ /^0x[0-9a-f]+$/ && tolower($0) ~ /yucha/ { print $1 }')
            sleep .25
        done
        xwininfo -root -tree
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
            if grep -Eq 'xdg_toplevel[@#].*set_app_id\("yucha"\)' "$scratch/yucha.log" &&
                    grep -Eq 'wl_surface[@#].*attach\(wl_buffer[@#]' "$scratch/yucha.log"; then
                echo "Verified native Wayland startup"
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
