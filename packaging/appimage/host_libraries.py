"""Exclude libraries that must come from the host desktop."""
import re
import subprocess
import sys
import tempfile
from pathlib import Path


HOST_LIBRARIES = re.compile(
    r"^(?:ld-linux[^/]*|lib(?:c|m|dl|rt|pthread|resolv|stdc\+\+|gcc_s|anl|util|nss_[^/]+|"
    r"GL[^/]*|EGL[^/]*|OpenGL|vulkan[^/]*|drm[^/]*|gbm|glapi|wayland-[^/]+|"
    r"X11(?:-xcb)?|xcb|fontconfig))\.so(?:\.|$)|_dri\.so$"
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
