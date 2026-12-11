"""Exclude libraries that must come from the host desktop."""
import re
import subprocess
import sys
import tempfile
from pathlib import Path


# AppImageCommunity/pkg2appimage excludelist and host graphics driver families.
HOST_LIBRARIES = re.compile(
    r"^(?:ld-linux[^/]*|lib(?:c|m|mvec|dl|rt|pthread|resolv|stdc\+\+|gcc_s|anl|util|"
    r"BrokenLocale|cidn|thread_db|nss_[^/]+|GL[^/]*|EGL[^/]*|OpenGL|vulkan(?:_[^/]+)?|"
    r"drm(?:_[^/]+)?|gbm|glapi|wayland-[^/]+|X11(?:-xcb)?|xcb(?:-dri[23])?|fontconfig|"
    r"asound|freetype|harfbuzz|com_err|expat|gpg-error|ICE|SM|usb-1\.0|uuid|z|"
    r"jack|pipewire-0\.3|fribidi|gmp))\.so(?:\.|$)|_dri\.so$"
)


def excluded(name):
    return bool(HOST_LIBRARIES.search(name))


def verify(image):
    with tempfile.TemporaryDirectory() as directory:
        subprocess.run([str(image.resolve()), "--appimage-extract"], cwd=directory,
                       stdout=subprocess.DEVNULL, check=True)
        forbidden = sorted(str(path.relative_to(directory))
                           for path in Path(directory, "squashfs-root").rglob("*")
                           if excluded(path.name))
    if forbidden:
        raise SystemExit("AppImage contains host libraries:\n" + "\n".join(forbidden))


if __name__ == "__main__":
    verify(Path(sys.argv[1]))
