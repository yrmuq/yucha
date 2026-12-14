#!/bin/sh
set -eu
if dpkg -s libmpv2 >/dev/null 2>&1; then
    exit 0
fi
set -- libmpv2 pipewire libspa-0.2-modules libopengl0 libegl1 \
    libxcb-cursor0 libxcb-icccm4 libxcb-image0 libxcb-keysyms1 \
    libxcb-render-util0 libxcb-util1 libxcb-xkb1 libxkbcommon-x11-0 \
    fontconfig fonts-dejavu-core
if [ -r shared-ci/desktop/install.sh ]; then
    exec sh shared-ci/desktop/install.sh "$@"
fi
sudo apt-get -o Acquire::Retries=3 update
exec sudo apt-get -o Acquire::Retries=3 install -y --no-install-recommends "$@"
