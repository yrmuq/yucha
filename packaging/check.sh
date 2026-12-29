#!/bin/sh
# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
set -eu

for script in packaging/install-deps.sh packaging/check.sh packaging/appimage/build.sh \
    packaging/appimage/AppRun packaging/appimage/yt-dlp.sh packaging/flatpak/build.sh packaging/flatpak/check.sh \
    packaging/tests/profile.sh packaging/tests/native-flatpak.sh; do
    sh -n "$script"
done
sh packaging/install-deps.sh
jq -e '."app-id" == "org.yqhome.yucha"' packaging/flatpak/org.yqhome.yucha.json >/dev/null
desktop-file-validate packaging/appimage/yucha.desktop
python3 -m compileall -q yucha tests packaging/appimage/bundle.py
python3 -m unittest discover -s tests -p test_appimage.py -v
python3 -m unittest discover -s tests -p test_proxy.py -v

cargo fmt --all --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked
version=$(cat VERSION)
target=$(cargo metadata --locked --format-version 1 --no-deps | jq -er .target_directory)
cargo build --locked -p yucha-desktop
sh packaging/tests/profile.sh "$target/debug/yucha-desktop" test "$version"
cargo build --locked -p yucha-desktop --features stable
sh packaging/tests/profile.sh "$target/debug/yucha-desktop" stable "$version"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
printf '1\n00:00:00,000 --> 00:00:02,000\nYucha\n' > "$work/sub.srt"
ffmpeg -nostdin -loglevel error -f lavfi -i testsrc2=size=320x180:rate=15 \
    -f lavfi -i sine=frequency=440 -i "$work/sub.srt" -t 2 -threads 1 \
    -c:v mpeg4 -c:a aac -c:s srt "$work/test.mkv"
YUCHA_TEST_VIDEO="$work/test.mkv" cargo test --locked -p yucha-desktop -- --ignored --exact playback::tests::playback
