#!/bin/sh
# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
set -eu

usr=${1:?AppDir usr directory required}
cache=${2:?download cache required}
test "$(uname -m)" = x86_64
version=2026.12.12
quickjs=0.19.0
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
fetch "https://github.com/quickjs-ng/quickjs/releases/download/v$quickjs/qjs-linux-x86_64" \
    "$cache/qjs" a3ccc5e977de30b9441a9100fa07479f2e307330d9df6cd62dec0ea7e14393cb
fetch "https://raw.githubusercontent.com/quickjs-ng/quickjs/v$quickjs/LICENSE" \
    "$cache/LICENSE.quickjs-ng" 96f73f9d2a16c21a36b418f06073be26e7d6d5e7c1bc99756b21a4f2c74ef171

python3 -I "$(dirname "$0")/bundle.py" --yt-dlp "$cache/yt-dlp_linux.zip" "$usr"
mv "$usr/bin/yt-dlp_linux" "$usr/bin/yt-dlp"
chmod 755 "$usr/bin/yt-dlp"
install -m 755 "$cache/qjs" "$usr/bin/qjs"
install -m 644 "$cache/LICENSE" "$cache/THIRD_PARTY_LICENSES.txt" "$cache/LICENSE.quickjs-ng" "$docs/"
test "$("$usr/bin/qjs" --version)" = "$quickjs"
test "$("$usr/bin/yt-dlp" --ignore-config --no-plugin-dirs --version)" = "$version"

# Record the exact packaged runtimes for the About page.
set -- "$usr"/bin/_internal/libpython*.so.1.0
test "$#" -eq 1 && test -f "$1" || exit 1
python_version=${1##*/libpython}
python_version=${python_version%.so.1.0}
printf 'yt-dlp %s\nQuickJS-NG %s\nPython %s\n' "$version" "$quickjs" "$python_version" > "$docs/versions.txt"
