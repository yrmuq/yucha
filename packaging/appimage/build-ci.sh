#!/bin/sh
# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
set -eu
ROOT="$(CDPATH= cd -- "$(dirname "$0")/../.." && pwd)"
# Ubuntu 24.04 is the newest LTS below the glibc 2.41 test host.
docker run --rm --mount "type=bind,src=$ROOT,dst=/src" --workdir /src \
    --env YUCHA_CHANNEL --env YUCHA_PRERELEASE_URL \
    ubuntu:24.04@sha256:261d8cb462e9e7dba34577fd5e443220b1d9cc650157958bbab4523a5c5124e2 sh -ec '
        test "$(getconf GNU_LIBC_VERSION)" = "glibc 2.39"
        export DEBIAN_FRONTEND=noninteractive
        apt-get update
        apt-get install -y --no-install-recommends \
            bash ca-certificates curl xz-utils git file binutils zsync \
            libmpv2 pipewire-bin libpipewire-0.3-modules libspa-0.2-modules \
            libegl1 libgl1 libxcb-cursor0 libxcb-icccm4 libxcb-image0 libxcb-keysyms1 \
            libxcb-render-util0 libxcb-util1 libxcb-xkb1 libxkbcommon-x11-0 \
            fonts-dejavu-core fontconfig-config python3
        bash packaging/appimage/build.sh
        chown -R "$(stat -c %u:%g /src)" /src/dist /src/packaging/appimage/build
    '
