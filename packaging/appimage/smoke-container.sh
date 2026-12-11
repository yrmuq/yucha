#!/bin/sh
set -eu
cd "$(dirname "$0")/../.."
for image in ubuntu:26.04 fedora:45; do
    docker run --rm --mount "type=bind,src=$PWD,dst=/source,readonly" \
        --workdir /source "$image" sh -ec '
        case "$1" in
            ubuntu:*) apt-get update -qq
                apt-get install -y --no-install-recommends dbus-daemon weston xvfb xauth x11-utils \
                    libopengl0 libegl1 libgl1 libgl1-mesa-dri libvulkan1 libfontconfig1 fonts-dejavu-core \
                    pipewire libjack-jackd2-0 libasound2t64 libusb-1.0-0 ;;
            fedora:*) dnf install -y dbus-daemon weston xorg-x11-server-Xvfb xorg-x11-xauth xwininfo \
                    libglvnd-opengl libglvnd-egl libglvnd-glx mesa-dri-drivers vulkan-loader fontconfig dejavu-sans-fonts \
                    pipewire-libs pipewire-jack-audio-connection-kit-libs alsa-lib libusb1 ;;
        esac
        xvfb-run -a dbus-run-session -- bash packaging/appimage/smoke.sh dist/Yucha-x86_64.AppImage x11
        dbus-run-session -- bash packaging/appimage/smoke.sh dist/Yucha-x86_64.AppImage wayland
    ' smoke "$image"
done
