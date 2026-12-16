#!/bin/sh
set -eu
python3 -m compileall -q yucha tests
for script in packaging/install-deps.sh packaging/check.sh packaging/appimage/build.sh \
    packaging/appimage/AppRun packaging/flatpak/build.sh packaging/flatpak/check.sh \
    packaging/tests/native-flatpak.sh; do
    sh -n "$script"
done
jq -e '."app-id" == "org.yqhome.yucha"' packaging/flatpak/org.yqhome.yucha.json >/dev/null
desktop-file-validate packaging/appimage/yucha.desktop
