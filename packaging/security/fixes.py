# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
"""Use Trivy findings as data and propose fixes confirmed by PyPI and pip."""

import json
import re
import subprocess
import sys
import urllib.error
import urllib.request
from pathlib import Path

from pip._vendor.packaging.requirements import Requirement
from pip._vendor.packaging.utils import canonicalize_name
from pip._vendor.packaging.version import InvalidVersion, Version

from report import findings

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "release"))
from dependency import pull


def released(package, version):
    url = f"https://pypi.org/pypi/{package}/{version}/json"
    try:
        with urllib.request.urlopen(url, timeout=30) as reply:
            release = json.load(reply)
    except urllib.error.HTTPError as error:
        if error.code == 404:
            return False
        raise
    return (canonicalize_name(release["info"]["name"]) == package
            and Version(release["info"]["version"]) == version
            and any(not item["yanked"] and item["packagetype"] == "bdist_wheel" for item in release["urls"]))


def verified_fixes(rows):
    for target, issue in rows:
        if target["Type"] not in {"pip", "python-pkg"} or not issue.get("FixedVersion"):
            continue
        name = canonicalize_name(issue["PkgName"])
        if not re.fullmatch(r"[a-z0-9]+(?:-[a-z0-9]+)*", name):
            continue
        for fixed in issue["FixedVersion"].split(","):
            try:
                version = Version(fixed.strip())
                installed = Version(issue["InstalledVersion"])
            except InvalidVersion:
                continue
            if version > installed and released(name, version):
                yield name, issue["VulnerabilityID"], version
                break


def propose(folder, expected, output, major):
    if (folder / "source").read_text().strip() != expected:
        raise SystemExit("The trusted updater received a report for another SHA")
    grouped = {}
    effective = folder / "gate"
    for row in findings(effective if effective.is_dir() else folder):
        for package, advisory, fixed in verified_fixes([row]):
            is_major = fixed.major != Version(row[1]["InstalledVersion"]).major
            if is_major == major:
                grouped.setdefault(package, {})[advisory] = str(fixed)
    path = Path("requirements.txt")
    lines = path.read_text().splitlines()
    applied = {}
    for package, advisories in grouped.items():
        fixed = max(map(Version, advisories.values()))
        candidate = lines[:]
        for index, line in enumerate(lines):
            if not line.strip() or line.lstrip().startswith("#"):
                continue
            req = Requirement(line)
            if canonicalize_name(req.name) != package:
                continue
            specs = [str(spec) for spec in req.specifier if spec.operator not in {">=", ">", "==", "==="}]
            incompatible = [spec for spec in req.specifier if spec.operator in {"<", "<=", "!="}
                            and not spec.contains(fixed, prereleases=True)]
            if incompatible and not major:
                print(f"{package} {fixed}: the fix needs a compatibility review")
                break
            specs = [spec for spec in specs if spec not in set(map(str, incompatible))]
            if any(spec.operator == ">=" and Version(spec.version) >= fixed for spec in req.specifier):
                break
            extras = f"[{','.join(sorted(req.extras))}]" if req.extras else ""
            marker = f"; {req.marker}" if req.marker else ""
            candidate[index] = req.name + extras + ",".join([f">={fixed}", *sorted(specs)]) + marker
            break
        else:
            candidate.append(f"{package}>={fixed}")
        if candidate == lines:
            continue
        path.write_text("\n".join(candidate) + "\n")
        result = subprocess.run([sys.executable, "-m", "pip", "install", "--dry-run", "--ignore-installed",
                                 "--only-binary=:all:", "-r", str(path)], capture_output=True, text=True)
        if result.returncode and not major:
            print(f"{package} {fixed}: no compatible Python 3.12 resolution")
            path.write_text("\n".join(lines) + "\n")
            continue
        applied[package] = advisories
        lines = candidate
    output.write_text(json.dumps(applied))


def confirm():
    state = json.loads(Path("dependency-candidate.json").read_text())
    folder = Path("scan-report")
    if (folder / "source").read_text().strip() != state["source"]:
        raise SystemExit("The rescan did not cover the tested dependency merge commit")
    pr = pull(state["number"])
    if pr["head"]["sha"] != state["head"]:
        raise SystemExit("The PR changed during validation")
    if pr["head"]["ref"] not in {"automation/security-fixes", "automation/security-fixes-major"}:
        return
    match = re.search(r"<!-- trivy-findings: (\{[^\n]+\}) -->", pr["body"] or "")
    expected = json.loads(match[1]) if match else {}
    if match is None:
        raise SystemExit("The security PR lacks its verified advisory metadata")
    for _, issue in findings(folder):
        package = canonicalize_name(issue["PkgName"])
        if issue["VulnerabilityID"] in expected.get(package, {}):
            raise SystemExit("The security update did not fix " + issue["VulnerabilityID"])


if __name__ == "__main__":
    if sys.argv[1] == "propose":
        propose(Path(sys.argv[2]), sys.argv[3], Path(sys.argv[4]), sys.argv[5] == "major")
    else:
        confirm()
