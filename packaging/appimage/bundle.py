# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
"""Stage the native Cargo executable, runtime libraries and redistribution notices."""

import ctypes
import json
import os
import re
import shutil
import subprocess
import sys
import tomllib
import zipfile
from pathlib import Path


def run(*args):
    return subprocess.check_output(args, text=True, env={**os.environ, "LC_ALL": "C"})


def install_binary(log, usr):
    notices = usr / "share/doc/yucha/rust"
    notices.mkdir(parents=True)
    records = {}
    shared = {}
    missing = {}
    binary = None
    for line in log.read_text().splitlines():
        item = json.loads(line)
        if item["reason"] != "compiler-artifact":
            continue
        if item.get("executable") and item["target"]["name"] == "yucha-desktop":
            binary = Path(item["executable"])
        package_id = item["package_id"]
        if package_id in records or package_id.startswith("path+"):
            continue
        manifest = Path(item["manifest_path"])
        package = tomllib.loads(manifest.read_text())["package"]
        key = f'{package["name"]}-{package["version"]}'
        owners = ", ".join(package.get("authors", []))
        license_id = package.get("license", package.get("license-file", ""))
        repository = package.get("repository", "")
        records[package_id] = f"{key}\t{license_id}\t{owners}\t{repository}"
        files = [p for p in manifest.parent.iterdir() if p.is_file() and
                 p.name.lower().startswith(("license", "licence", "copyright", "copying", "notice"))]
        if package["name"] == "epaint_default_fonts":
            files.extend((manifest.parent / "fonts").glob("*.txt"))
        if package.get("license-file"):
            files.append(manifest.parent / package["license-file"])
        if files and repository:
            shared[repository, license_id] = files
        elif not files and "Apache-2.0" not in license_id:
            missing[key] = (repository, license_id)
        for directory in ("aws-lc", "third_party/fiat"):
            nested = manifest.parent / directory / "LICENSE"
            if nested.is_file():
                dest = notices / key / directory / "LICENSE"
                dest.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(nested, dest)
        for path in files:
            dest = notices / key / path.name
            dest.parent.mkdir(exist_ok=True)
            shutil.copyfile(path, dest)
    # Some crates in a workspace publish a single copy of their common license.
    for key, source in missing.items():
        files = shared.get(source)
        # https://github.com/jimmystridh/cookie-scoop/blob/f9513f65f7dc3576147589e8b145b1de71e5b390/LICENSE
        if key == "cookie-scoop-0.3.0" and source == ("https://github.com/jimmystridh/cookie-scoop", "MIT"):
            license_file = Path(__file__).with_name("licenses") / key / "LICENSE"
            if license_file.is_file() and license_file.stat().st_size:
                files = [license_file]
        if not files:
            raise SystemExit(f"Missing redistribution notices for {key}")
        (notices / key).mkdir(exist_ok=True)
        for path in files:
            shutil.copyfile(path, notices / key / path.name)
    if not binary or not records:
        raise SystemExit("Missing Cargo artifacts for yucha-desktop")
    (notices / "packages.txt").write_text("\n".join(sorted(records.values())) + "\n")
    shutil.copy2(binary, usr / "bin/yucha-desktop")


# Use the common AppImage exclusion policy in CI and its equivalent for standalone AppDir builds.
POLICY = Path("shared-ci/desktop/excluded-library.sh")
HOST = re.compile(
    r"^(?:ld-linux[^/]*|lib(?:c|m|mvec|dl|rt|pthread|resolv|stdc\+\+|gcc_s|anl|util|"
    r"BrokenLocale|cidn|thread_db|nss_[^/]+|GL[^/]*|EGL[^/]*|OpenGL|vulkan(?:_[^/]+)?|"
    r"drm(?:_[^/]+)?|gbm[^/]*|gallium[^/]*|glapi|wayland-[^/]+|X11[^/]*|xcb(?:-dri[^/]*)?|fontconfig|"
    r"asound|freetype|harfbuzz|com_err|expat|gpg-error|ICE|SM|usb-1\.0|uuid|z|"
    r"jack|pipewire-0\.3|fribidi|gmp))\.so(?:\.|$)|_dri\.so$"
)


def excluded(name):
    if not POLICY.is_file():
        return bool(HOST.search(name))
    status = subprocess.run(["sh", POLICY, name]).returncode
    if status not in (0, 1):
        raise SystemExit("Library exclusion check failed")
    return status == 0


def unpack_ytdlp(source, usr):
    # The upstream directory build bundles some libraries supplied by the host.
    with zipfile.ZipFile(source) as archive:
        for entry in archive.infolist():
            name = Path(entry.filename).name
            if ".so" in name and excluded(name):
                continue
            archive.extract(entry, usr / "bin")


def install_libraries(usr):
    destination = usr / "lib/yucha"
    destination.mkdir(parents=True)
    search = [Path(p) for p in os.getenv("LD_LIBRARY_PATH", "").split(":") if p]
    available = {}
    for line in run(shutil.which("ldconfig") or "/sbin/ldconfig", "-p").splitlines():
        if " => " in line:
            available.setdefault(line.split()[0], Path(line.split(" => ")[1]))
    libraries = {}
    # libmpv, the desktop portal and X11 input helpers are loaded on demand.
    for name in ("libmpv.so.2", "libdbus-1.so.3", "libxkbcommon-x11.so.0",
                 "libXcursor.so.1", "libXi.so.6", "libXrandr.so.2"):
        path = next((p / name for p in search if (p / name).is_file()), available.get(name))
        if not path:
            raise SystemExit(f"Missing runtime library: {name}")
        libraries[name] = path
        for line in run("ldd", path).splitlines():
            if " => " not in line:
                continue
            soname, location = line.strip().split(" => ", 1)
            if location == "not found":
                raise SystemExit(f"{path} requires missing {soname}")
            libraries[soname] = Path(location.rsplit(" (0x", 1)[0].strip())

    # Only a Flatpak stage can fill gaps in its platform. AppImages use host libraries.
    runtime = os.environ.get("YUCHA_FLATPAK_RUNTIME") if os.getenv("YUCHA_APPDIR_ONLY") == "1" else None
    extras = {"libjack.so.0", "libpipewire-0.3.so.0", "libusb-1.0.so.0"}
    bundled = set()
    for name, path in libraries.items():
        needed = runtime and name in extras and not any((Path(runtime) / "lib").glob("*/" + name))
        if excluded(name) and not needed:
            continue
        if name.startswith(("libQt", "libgtk-", "libpython", "libnode.")):
            raise SystemExit(f"Unexpected desktop runtime: {name}")
        real = path.resolve(strict=True)
        if real not in bundled:
            shutil.copy2(real, destination / real.name)
            bundled.add(real)
        if name != real.name:
            (destination / name).symlink_to(real.name)
    install_notices(usr, bundled)


def install_notices(usr, libraries):
    docs = usr / "share/doc"
    packages = set()
    for line in run("dpkg-query", "-S", *sorted(libraries)).splitlines():
        owner, file = line.split(": ", 1)
        name = owner.split(":")[0]
        if name in packages:
            continue
        packages.add(name)
        prefix = next(p for p in Path(file).parents if p.name == "usr")
        (docs / name).mkdir(exist_ok=True)
        shutil.copyfile(prefix / "share/doc" / name / "copyright", docs / name / "copyright")
    fmt = '${Package} ${Version}\t${source:Package} ${source:Version}\n'
    versions = run("dpkg-query", "-W", "-f=" + fmt, *sorted(packages))
    (docs / "yucha/ubuntu-packages.txt").write_text(versions)
    shutil.copytree("/usr/share/common-licenses", usr / "share/common-licenses")


def verify(usr):
    lib = usr / "lib/yucha"
    mpv = ctypes.CDLL("libmpv.so.2")
    av = ctypes.CDLL(str(next(lib.glob("libavcodec.so.*"))))
    av.avcodec_find_decoder_by_name.argtypes = [ctypes.c_char_p]
    av.avcodec_find_decoder_by_name.restype = ctypes.c_void_p
    for codec in (b"h264", b"hevc", b"av1"):
        if not av.avcodec_find_decoder_by_name(codec):
            raise SystemExit(f"Bundled FFmpeg is missing {codec.decode()}")
    mpv.mpv_create.restype = ctypes.c_void_p
    player = ctypes.c_void_p(mpv.mpv_create())
    if not player.value:
        raise SystemExit("Cannot create bundled libmpv instance")
    try:
        for option, value in [(b"config", b"no"), (b"ao", b"null"), (b"vo", b"null")]:
            if mpv.mpv_set_option_string(player, option, value) < 0:
                raise SystemExit(f"Cannot set mpv option {option!r}")
        if mpv.mpv_initialize(player) < 0:
            raise SystemExit("Cannot initialize bundled libmpv")
        mpv.mpv_get_property_string.restype = ctypes.c_void_p
        raw = ctypes.c_void_p(mpv.mpv_get_property_string(player, b"mpv-version"))
        version = ctypes.string_at(raw) if raw.value else b""
        mpv.mpv_free(raw)
        match = re.search(rb"([0-9]+)\.([0-9]+)\.([0-9]+)", version)
        if not match or tuple(map(int, match.groups())) < (0, 40, 0):
            raise SystemExit(f"libmpv 0.40 or newer required, got {version!r}")
        for line in Path("/proc/self/maps").read_text().splitlines():
            fields = line.split(maxsplit=5)
            if len(fields) == 6 and fields[5].startswith("/"):
                path = Path(fields[5])
                if (lib / path.name).exists() and not path.is_relative_to(lib):
                    raise SystemExit(f"Host library shadows a bundled library: {path}")
        print(f"Verified {version.decode()}, h264, HEVC and AV1")
    finally:
        mpv.mpv_terminate_destroy(player)


if __name__ == "__main__":
    if sys.argv[1] == "--yt-dlp":
        unpack_ytdlp(Path(sys.argv[2]), Path(sys.argv[3]))
        sys.exit(0)
    usr = Path(sys.argv[2]).resolve() / "usr"
    if sys.argv[1] == "--verify":
        verify(usr)
    else:
        install_binary(Path(sys.argv[1]), usr)
        install_libraries(usr)
