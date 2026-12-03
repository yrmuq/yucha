FROM almalinux:10.3@sha256:ccf217024b3d5e268cc208d1edb384a1edee6359370cf6ea1ecbc42254e57375

RUN dnf -y install dnf-plugins-core epel-release \
    && dnf config-manager --set-enabled crb \
    && dnf -y install https://download1.rpmfusion.org/free/el/rpmfusion-free-release-10.noarch.rpm \
    && dnf -y --setopt=install_weak_deps=False install \
        bash ca-certificates curl-minimal xz git file binutils patchelf findutils tar gzip python3 \
        mpv-libs ffmpeg-libs pipewire pipewire-libs SDL3 \
        libglvnd-egl libglvnd-glx libxcb xcb-util-cursor xcb-util-wm xcb-util-image \
        xcb-util-keysyms xcb-util-renderutil xcb-util libxkbcommon-x11 \
        dejavu-sans-fonts fontconfig \
    && dnf clean all
