#!/bin/sh
# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
set -eu

if command -v ffmpeg >/dev/null && command -v desktop-file-validate >/dev/null &&
    python3 -c 'import ctypes
for lib in ["libmpv.so.2", "libxkbcommon-x11.so.0", "libXcursor.so.1", "libXi.so.6", "libXrandr.so.2"]:
    ctypes.CDLL(lib)' 2>/dev/null; then
    exit 0
fi
set -- libmpv2 ffmpeg pipewire libspa-0.2-modules libopengl0 libegl1 \
    libxkbcommon-x11-0 libxcursor1 libxi6 libxrandr2 libdbus-1-3 \
    fontconfig fonts-dejavu-core desktop-file-utils
if [ -r shared-ci/desktop/install.sh ]; then
    exec sh shared-ci/desktop/install.sh "$@"
fi
sudo apt-get -o Acquire::Retries=3 update
exec sudo apt-get -o Acquire::Retries=3 install -y --no-install-recommends "$@"
