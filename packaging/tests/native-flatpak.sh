#!/bin/sh
set -eu
channel=${1:?Flatpak channel required}
app=org.yqhome.yucha
set -- dbus-daemon weston xvfb xauth x11-utils
if [ -r shared-ci/desktop/install.sh ]; then
    sh shared-ci/desktop/install.sh "$@"
else
    sudo apt-get update -qq
    sudo apt-get install -y --no-install-recommends "$@"
fi

export FLATPAK_USER_DIR
FLATPAK_USER_DIR=$(mktemp -d)
trap 'find "$FLATPAK_USER_DIR" -depth -delete' EXIT
flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
case "$channel" in
    stable)
        X11_TITLE=yucha
        flatpak remote-add --user --gpg-import=flatpak-repo/yucha.gpg yucha "file://$PWD/flatpak-repo"
        flatpak install --user --noninteractive yucha "$app//stable"
        ;;
    test)
        app=org.yqhome.yucha.Devel
        X11_TITLE='yucha dev'
        runtime=$(jq -er '."runtime-version"' packaging/flatpak/org.yqhome.yucha.json)
        flatpak install --user --noninteractive flathub "org.freedesktop.Platform//$runtime"
        flatpak install --user --noninteractive --bundle dist/Yucha-x86_64.flatpak
        ;;
    *) exit 1 ;;
esac
export X11_TITLE EXACT_TITLE=true
test "$(flatpak run --user "$app" --version)" = "$X11_TITLE $(cat VERSION)"
timeout 30s flatpak run --user "$app" --yt-dlp-version
timeout 30s flatpak run --user --env=XDG_CONFIG_HOME=/tmp/config --env=XDG_RUNTIME_DIR=/tmp/run "$app" --self-test
dbus-run-session -- sh shared-ci/desktop/gui.sh flatpak wayland "$app"
dbus-run-session -- xvfb-run -a sh shared-ci/desktop/gui.sh flatpak x11 "$app"
