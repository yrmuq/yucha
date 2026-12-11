"""Refresh explicit GitHub runner, smoke-test and Flatpak runtime versions."""
import re
import subprocess
from pathlib import Path

from importlib import import_module

fetch = import_module("pin-tools").fetch


def change(path, pattern, replacement):
    text = path.read_text()
    updated = re.sub(pattern, replacement, text, flags=re.M)
    if updated != text:
        path.write_text(updated)


def update():
    runners = fetch("https://raw.githubusercontent.com/actions/runner-images/main/README.md").decode()
    series = max(map(int, re.findall(r"`ubuntu-(\d+)\.04`", runners)))
    fedora = fetch("https://fedoraproject.org/releases.json").decode()
    import json
    fedora_version = max(int(item["version"]) for item in json.loads(fedora)
                         if str(item["version"]).isdigit())
    for image in (f"ubuntu:{series}.04", f"fedora:{fedora_version}"):
        subprocess.run(["docker", "manifest", "inspect", image], stdout=subprocess.DEVNULL, check=True)
    subprocess.run(["flatpak", "remote-add", "--user", "--if-not-exists", "flathub",
                    "https://dl.flathub.org/repo/flathub.flatpakrepo"], check=True)
    refs = subprocess.check_output(["flatpak", "remote-ls", "--user", "--runtime", "--arch=x86_64",
                                    "--columns=application,branch", "flathub"], text=True)
    versions = re.findall(r"^org\.freedesktop\.Platform\s+(\d+\.\d+)\s*$", refs, re.M)
    runtime = max(versions, key=lambda version: tuple(map(int, version.split("."))))
    for workflow in Path(".github/workflows").glob("*.yml"):
        change(workflow, r"(?<=runs-on: ubuntu-)\d+\.04", f"{series}.04")
    change(Path(".github/actions/build/action.yml"), r"(?<=ubuntu-)\d+\.04", f"{series}.04")
    change(Path("packaging/appimage/build-ci.sh"), r"(?<=ubuntu:)\d+\.04", f"{series}.04")
    smoke = Path("packaging/appimage/smoke-container.sh")
    change(smoke, r"(?<=ubuntu:)\d+\.04", f"{series}.04")
    change(smoke, r"(?<=fedora:)\d+", str(fedora_version))
    change(Path("packaging/flatpak/build.sh"), r"^runtime=\d+\.\d+$", f"runtime={runtime}")


if __name__ == "__main__":
    update()
