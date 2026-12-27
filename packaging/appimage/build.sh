#!/bin/sh
# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
set -eu

ROOT="$(CDPATH= cd -- "$(dirname "$0")/../.." && pwd)"
PACK="$(CDPATH= cd -- "$(dirname "$0")" && pwd)"
WORK="$PACK/build"
CACHE="$WORK/cache"
APPDIR="$WORK/AppDir"
DIST="$ROOT/dist"
mkdir -p "$CACHE" "$DIST"
rm -f "$DIST/Yucha-x86_64.flatpak" "$DIST/SHA256SUMS" "$DIST/Yucha-x86_64.AppImage.zsync"
channel=${CHANNEL:-${YUCHA_CHANNEL:-stable}}

sh "$ROOT/packaging/install-deps.sh"

PY_URL="https://github.com/astral-sh/python-build-standalone/releases/download/20261211/cpython-3.12.16%2B20261211-x86_64-unknown-linux-gnu-install_only_stripped.tar.gz"
PY_SHA="cd332a11067f6b347839bc5f88a350b0bc00437a1e1db7629d66e03a7d4fba56"
PY_TAR="$CACHE/cpython-3.12.16-install_only_stripped.tar.gz"
NODE_DIST="node-v24.24.0-linux-x64"
NODE_TAR="$CACHE/$NODE_DIST.tar.xz"
NODE_URL="https://nodejs.org/download/release/v24.24.0/node-v24.24.0-linux-x64.tar.xz"
NODE_SHA="e18f625c59096773a08eabc889e41a9b44a265478ca3ad36441b66f8216dde17"

fetch() {
    url="$1"
    dest="$2"
    want="$3"
    if [ -s "$dest" ] && echo "$want  $dest" | sha256sum -c - >/dev/null 2>&1; then
        return 0
    fi
    echo "fetch $url"
    curl -fL --retry 3 -o "$dest.part" "$url"
    mv "$dest.part" "$dest"
    if ! echo "$want  $dest" | sha256sum -c -; then
        echo "sha256 mismatch for $dest" >&2
        rm -f "$dest"
        exit 1
    fi
}

fetch "$PY_URL" "$PY_TAR" "$PY_SHA"
fetch "$NODE_URL" "$NODE_TAR" "$NODE_SHA"

if ! command -v file >/dev/null 2>&1; then
    echo "appimagetool needs the file(1) command. Install the 'file' package and rerun." >&2
    exit 1
fi

rm -rf "$APPDIR"
mkdir -p "$APPDIR/usr/bin" \
    "$APPDIR/usr/share/applications" \
    "$APPDIR/usr/share/icons/hicolor/256x256/apps" \
    "$APPDIR/payload/third_party"

tar -xzf "$PY_TAR" -C "$APPDIR"
test -x "$APPDIR/python/bin/python3"
tar -xJf "$NODE_TAR" -C "$APPDIR/usr/bin" --strip-components=2 "$NODE_DIST/bin/node"
tar -xJOf "$NODE_TAR" "$NODE_DIST/LICENSE" > "$APPDIR/payload/LICENSE.node"

PIP_CACHE_DIR="$CACHE/pip" "$APPDIR/python/bin/python3" -m pip install \
    --disable-pip-version-check \
    --no-warn-script-location \
    -r "$ROOT/requirements.txt"
# pip itself is not used when the image runs.
site=$("$APPDIR/python/bin/python3" -c 'import sysconfig; print(sysconfig.get_path("purelib"))')
rm -rf "$site/pip" "$site"/pip-*.dist-info
rm -f "$APPDIR/python/bin/pip" "$APPDIR/python/bin/pip3" "$APPDIR/python/bin/pip3.12"

cat > "$APPDIR/usr/bin/yt-dlp" << 'SH'
#!/bin/sh
set -eu
here="$(dirname "$(readlink -f "$0")")"
exec "$here/../../python/bin/python3" -m yucha.ytdl --no-js-runtimes --js-runtimes "node:$here/node" "$@"
SH
chmod +x "$APPDIR/usr/bin/yt-dlp"
"$APPDIR/usr/bin/node" --version

cp -a "$ROOT/VERSION" "$ROOT/yucha" "$ROOT/languages" "$ROOT/LICENSE" "$ROOT/NOTICE" "$ROOT/README.md" \
    "$APPDIR/payload/"
if [ "$channel" != stable ]; then
    touch "$APPDIR/payload/.draft"
fi
cp -a "$ROOT/third_party/syncplay" "$ROOT/third_party/README.md" \
    "$APPDIR/payload/third_party/"
cp -a "$PACK/BUNDLED.txt" "$APPDIR/payload/BUNDLED.txt"
PYTHONNOUSERSITE=1 PYTHONPATH="$APPDIR/payload" "$APPDIR/usr/bin/yt-dlp" --version
find "$APPDIR/payload" -type d -name __pycache__ -print0 | xargs -0r rm -rf
find "$APPDIR/payload" -name '*.pyc' -delete

# The picture is drawn by libmpv inside the window, not by a second mpv
# window. Copy the library and the libraries it needs, except the ones the
# desktop already provides (libc, the graphics driver and display clients).
EXCLUDED_SCRIPT="$ROOT/shared-ci/desktop/excluded-library.sh" APPDIR="$APPDIR" python3 - << 'PY'
import os, re, shutil, subprocess
from pathlib import Path

dest = Path(os.environ["APPDIR"]) / "usr" / "lib" / "yucha"
dest.mkdir(parents=True, exist_ok=True)
listed = subprocess.check_output(["ldconfig", "-p"], text=True, errors="replace")
src = None
for line in listed.splitlines():
    if "libmpv.so" in line and "=>" in line:
        src = line.split("=>", 1)[1].strip()
        break
if not src or not os.path.isfile(src):
    raise SystemExit("libmpv was not found. Install the libmpv shared library and rerun.")

excluded_script = Path(os.environ["EXCLUDED_SCRIPT"])
HOST_LIBS = re.compile(
    r"^(?:ld-linux[^/]*|lib(?:c|m|mvec|dl|rt|pthread|resolv|stdc\+\+|gcc_s|anl|util|"
    r"BrokenLocale|cidn|thread_db|nss_[^/]+|GL[^/]*|EGL[^/]*|OpenGL|vulkan(?:_[^/]+)?|"
    r"drm(?:_[^/]+)?|gbm|glapi|wayland-[^/]+|X11(?:-xcb)?|xcb(?:-dri[23])?|fontconfig|"
    r"asound|freetype|harfbuzz|com_err|expat|gpg-error|ICE|SM|usb-1\.0|uuid|z|"
    r"jack|pipewire-0\.3|fribidi|gmp))\.so(?:\.|$)|_dri\.so$"
)
seen = set()

def skipped(name):
    if excluded_script.is_file():
        return subprocess.run(["sh", str(excluded_script), name]).returncode == 0
    return bool(HOST_LIBS.search(name))

def take(path, subdir=""):
    # Keep the name the loader asks for. ldd prints the SONAME, which can
    # be a link to a versioned file. Copying only the real file leaves
    # the short name missing, and the player dies on startup.
    if not os.path.exists(path):
        return
    name = os.path.basename(path)
    if skipped(name):
        return
    real = os.path.realpath(path)
    if not os.path.isfile(real):
        return
    real_name = os.path.basename(real)
    folder = dest / subdir
    folder.mkdir(parents=True, exist_ok=True)
    link = folder / name
    if not (folder / real_name).exists():
        shutil.copy2(real, folder / real_name)
    if real not in seen:
        seen.add(real)
        out = subprocess.check_output(["ldd", real], text=True, errors="replace")
        for line in out.splitlines():
            if "=>" not in line:
                continue
            dep = line.split("=>", 1)[1].strip().split()[0]
            if dep.startswith("/") and os.path.exists(dep):
                take(dep)
    if name != real_name and not link.exists():
        link.symlink_to(real_name)

take(src)
entry = dest / "libmpv.so.2"
if not entry.exists():
    shutil.copy2(os.path.realpath(src), entry)

# Qt's platform plugins load XCB helpers that are not libmpv dependencies.
for name in ("libxcb-cursor.so.0", "libxcb-icccm.so.4", "libxcb-image.so.0",
             "libxcb-keysyms.so.1", "libxcb-render-util.so.0", "libxcb-util.so.1",
             "libxcb-xkb.so.1", "libxkbcommon-x11.so.0"):
    path = next((line.split("=>", 1)[1].strip() for line in listed.splitlines()
                 if line.split() and line.split()[0] == name), None)
    if not path:
        raise SystemExit("Missing Qt platform library: " + name)
    shutil.copy2(path, dest / name)

missing = []
out = subprocess.check_output(["readelf", "-d", str(entry)], text=True, errors="replace")
for name in re.findall(r"Shared library: \[([^\]]+)\]", out):
    if skipped(name):
        continue
    if not (dest / name).exists():
        missing.append(name)
if missing:
    raise SystemExit("libmpv is missing libraries:\n" + "\n".join(missing))
print("bundled libmpv from", src)
PY

QT_QPA_PLATFORM=offscreen PYTHONNOUSERSITE=1 PYTHONPATH="$APPDIR/payload" \
    YUCHA_LIBMPV="$APPDIR/usr/lib/yucha/libmpv.so.2" \
    LD_LIBRARY_PATH="$APPDIR/usr/lib/yucha${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" \
    "$APPDIR/python/bin/python3" -m unittest discover -s "$ROOT/tests" -v

cp "$PACK/AppRun" "$APPDIR/AppRun"
# Syncplay runs `mpv --version` and then attaches to libmpv. The stub
# prints the version of the libmpv package copied above.
raw=$(
    PYTHONNOUSERSITE=1 PYTHONPATH="$APPDIR/payload" \
        YUCHA_LIBMPV="$APPDIR/usr/lib/yucha/libmpv.so.2" \
        LD_LIBRARY_PATH="$APPDIR/usr/lib/yucha${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" \
        "$APPDIR/python/bin/python3" - <<'PYMPV'
import ctypes
import os
import re
from pathlib import Path

from yucha.engine import _import_mpv

mpv = _import_mpv()
bundle = Path(os.environ["YUCHA_LIBMPV"]).parent
image = bundle.parents[2]
external = set()
for line in Path("/proc/self/maps").read_text().splitlines():
    fields = line.split(maxsplit=5)
    if len(fields) == 6 and fields[5].startswith("/"):
        path = Path(fields[5])
        if (bundle / path.name).exists() and not path.is_relative_to(image):
            external.add(str(path))
if external:
    raise SystemExit("Host libraries shadow AppImage dependencies:\n" + "\n".join(sorted(external)))

player = mpv.MPV(vo="null", ao="null", config="no")
try:
    version = re.search(r"\bv?(\d+\.\d+\.\d+)\b", player.mpv_version)
    if not version:
        raise SystemExit("Unable to read the bundled libmpv version")
    if tuple(map(int, version[1].split("."))) < (0, 40, 0):
        raise SystemExit("The AppImage requires libmpv 0.40 or newer")
    avcodec = ctypes.CDLL(os.path.join(os.path.dirname(os.environ["YUCHA_LIBMPV"]), "libavcodec.so.62"))
    avcodec.avcodec_find_decoder_by_name.argtypes = [ctypes.c_char_p]
    avcodec.avcodec_find_decoder_by_name.restype = ctypes.c_void_p
    for codec in (b"h264", b"hevc", b"av1"):
        if not avcodec.avcodec_find_decoder_by_name(codec):
            raise SystemExit("Bundled FFmpeg is missing the decoder for " + codec.decode())
    print(version[1])
finally:
    player.terminate()
PYMPV
)
printf '%s\n' '#!/bin/sh' "echo \"mpv ${raw}\"" > "$APPDIR/mpv-launch"
chmod +x "$APPDIR/AppRun" "$APPDIR/mpv-launch"
launcher=yucha
if [ "$channel" != stable ]; then launcher=yucha-dev; fi
ln -s ../../AppRun "$APPDIR/usr/bin/$launcher"
desktop="$APPDIR/$launcher.desktop"
cp "$PACK/yucha.desktop" "$desktop"
if [ "$channel" != stable ]; then
    sed -i 's/^Name=yucha$/Name=yucha dev/;s/^Exec=yucha /Exec=yucha-dev /;s/^Icon=yucha$/Icon=yucha-dev/;s/^StartupWMClass=yucha$/StartupWMClass=yucha dev/' "$desktop"
fi
printf 'X-AppImage-Version=%s\n' "$(cat "$ROOT/VERSION")" >> "$desktop"
cp "$desktop" "$APPDIR/usr/share/applications/$launcher.desktop"
cp "$PACK/yucha.png" "$APPDIR/$launcher.png"
cp "$PACK/yucha.png" "$APPDIR/.DirIcon"
cp "$PACK/yucha.png" "$APPDIR/usr/share/icons/hicolor/256x256/apps/$launcher.png"

if [ "${YUCHA_APPDIR_ONLY:-0}" = 1 ]; then
    exit 0
fi

export CHANNEL="$channel"
export APP_NAME="Yucha"
if [ ! -r "$ROOT/shared-ci/desktop/appimage.sh" ]; then
    echo "Missing shared-ci/desktop/appimage.sh" >&2
    exit 1
fi
exec sh "$ROOT/shared-ci/desktop/appimage.sh" "$APPDIR"
