#!/bin/sh
# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
set -eu

usr=${1:?AppDir usr directory required}
cache=${2:?download cache required}
test "$(uname -m)" = x86_64
version=2026.12.12
node=node-v24.24.0-linux-x64
docs="$usr/share/doc/yucha/yt-dlp"
mkdir -p "$usr/bin" "$docs" "$cache"

verify() {
    printf '%s  %s\n' "$1" "$2" | sha256sum --check --status
}

fetch() {
    if [ ! -f "$2" ] || ! verify "$3" "$2"; then
        curl -q --proto '=https' --proto-redir '=https' -fLsS --retry 3 "$1" -o "$2.part"
        verify "$3" "$2.part" || { echo "Checksum mismatch for $1" >&2; exit 1; }
        mv "$2.part" "$2"
    fi
}

# Use the official directory build so each video can start without unpacking Python.
fetch "https://github.com/yt-dlp/yt-dlp/releases/download/$version/yt-dlp_linux.zip" \
    "$cache/yt-dlp_linux.zip" 37490532c844b62736f0625b355ef7af7f9006ffc7a7fcb51a4a0edd07294367
fetch "https://raw.githubusercontent.com/yt-dlp/yt-dlp/$version/LICENSE" \
    "$cache/LICENSE" 7e12e5df4bae12cb21581ba157ced20e1986a0508dd10d0e8a4ab9a4cf94e85c
fetch "https://raw.githubusercontent.com/yt-dlp/yt-dlp/$version/THIRD_PARTY_LICENSES.txt" \
    "$cache/THIRD_PARTY_LICENSES.txt" 510233b06ab5222b087d3384ac82ee3f369fde9991fb71e08175d88b72383584
fetch "https://nodejs.org/download/release/v24.24.0/$node.tar.xz" \
    "$cache/node.tar.xz" e18f625c59096773a08eabc889e41a9b44a265478ca3ad36441b66f8216dde17

python3 -I "$(dirname "$0")/bundle.py" --yt-dlp "$cache/yt-dlp_linux.zip" "$usr"
mv "$usr/bin/yt-dlp_linux" "$usr/bin/yt-dlp"
chmod 755 "$usr/bin/yt-dlp"
install -m 644 "$cache/LICENSE" "$cache/THIRD_PARTY_LICENSES.txt" "$docs/"
tar -xJf "$cache/node.tar.xz" -C "$usr/bin" --strip-components=2 "$node/bin/node"
tar -xJOf "$cache/node.tar.xz" "$node/LICENSE" > "$docs/LICENSE.node"
test "$("$usr/bin/node" --version)" = v24.24.0
test "$("$usr/bin/yt-dlp" --ignore-config --no-plugin-dirs --version)" = "$version"
