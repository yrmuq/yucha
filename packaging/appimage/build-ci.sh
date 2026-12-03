#!/bin/sh
# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
set -eu
ROOT="$(CDPATH= cd -- "$(dirname "$0")/../.." && pwd)"
docker build --tag yucha-appimage-build - < "$ROOT/packaging/appimage/Dockerfile"
docker run --rm --mount "type=bind,src=$ROOT,dst=/src" --workdir /src \
    --env YUCHA_CHANNEL yucha-appimage-build sh -ec '
        test "$(getconf GNU_LIBC_VERSION)" = "glibc 2.39"
        rpm -q mpv-libs ffmpeg-libs libva pipewire-libs
        bash packaging/appimage/build.sh
        chown -R "$(stat -c %u:%g /src)" /src/dist /src/packaging/appimage/build
    '

cd "$ROOT"
channel=${YUCHA_CHANNEL:-stable}
image=dist/yucha-x86_64.AppImage
case "$channel" in
    stable) zsyncmake -u "${image##*/}" -o "$image.zsync" "$image" ;;
    prerelease) zsyncmake -u "${YUCHA_PRERELEASE_URL:?}" -o "$image.zsync" "$image" ;;
esac
python3 packaging/appimage/verify.py dist --write --channel "$channel"
