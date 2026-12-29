#!/bin/sh
# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
set -eu

cd "$(dirname "$0")/../.."
pack="$PWD/packaging/appimage"
work="$pack/build"
appdir="$work/AppDir"
channel=${CHANNEL:-${YUCHA_CHANNEL:-test}}
version=$(cat VERSION)
case "$channel" in
    stable)
        app=org.yqhome.yucha
        label=yucha
        launcher=yucha
        set -- --features stable
        ;;
    test|draft|dev)
        app=org.yqhome.yucha.Devel
        label='yucha dev'
        launcher=yucha-dev
        set --
        ;;
    *) echo "Unexpected channel: $channel" >&2; exit 1 ;;
esac
test -z "${DEV_VERSION:-}" || test "$DEV_VERSION" = "$version"
sh packaging/install-deps.sh
mkdir -p "$work"
cargo build --locked --release --package yucha-desktop --message-format=json-render-diagnostics "$@" > "$work/artifacts.jsonl"

rm -rf "$appdir"
mkdir -p "$appdir/usr/bin" "$appdir/usr/share/applications" \
    "$appdir/usr/share/icons/hicolor/256x256/apps" "$appdir/usr/share/doc/yucha"
python3 "$pack/bundle.py" "$work/artifacts.jsonl" "$appdir"
sh "$pack/yt-dlp.sh" "$appdir/usr" "$work/cache/yt-dlp"
install -m 755 "$pack/AppRun" "$appdir/AppRun"
ln -s ../../AppRun "$appdir/usr/bin/$launcher"
install -m 644 VERSION LICENSE NOTICE "$pack/BUNDLED.txt" "$appdir/usr/share/doc/yucha/"
mkdir -p "$appdir/usr/share/yucha"
cp -R languages "$appdir/usr/share/yucha/"

desktop="$appdir/$app.desktop"
sed -e "s/^Name=.*/Name=$label/" -e "s/^Exec=.*/Exec=$launcher %F/" \
    -e "s/^Icon=.*/Icon=$app/" -e "s/^StartupWMClass=.*/StartupWMClass=$app/" \
    "$pack/yucha.desktop" > "$desktop"
printf 'X-AppImage-Version=%s\n' "$version" >> "$desktop"
desktop-file-validate "$desktop"
install -m 644 "$desktop" "$appdir/usr/share/applications/"
install -m 644 "$pack/yucha.png" "$appdir/$app.png"
ln -s "$app.png" "$appdir/.DirIcon"
install -m 644 "$pack/yucha.png" "$appdir/usr/share/icons/hicolor/256x256/apps/$app.png"

chmod -R a+rX "$appdir"
LD_LIBRARY_PATH="$appdir/usr/lib/yucha${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" \
    python3 "$pack/bundle.py" --verify "$appdir"
sh packaging/tests/profile.sh "$appdir/AppRun" "$channel" "$version"

if [ "${YUCHA_APPDIR_ONLY:-0}" = 1 ]; then
    exit 0
fi
export CHANNEL="$channel" APP_NAME=Yucha
rm -f "dist/Yucha-$(uname -m).AppImage.zsync"
exec sh shared-ci/desktop/appimage.sh "$appdir"
