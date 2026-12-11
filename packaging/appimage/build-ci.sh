#!/bin/sh
set -eu
cd "$(dirname "$0")/../.."
test "$(uname -m)" = x86_64
. /etc/os-release
test "$ID:$VERSION_ID" = ubuntu:26.04
bash packaging/appimage/build.sh
image=dist/Yucha-x86_64.AppImage
python3 packaging/appimage/host_libraries.py "$image"
if [ "${YUCHA_CHANNEL:-stable}" = stable ]; then
    zsyncmake -u "${image##*/}" -o "$image.zsync" "$image"
fi
python3 packaging/appimage/verify.py dist --channel "${YUCHA_CHANNEL:-stable}"
