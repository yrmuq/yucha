# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later

import json
import subprocess
import sys
from pathlib import Path

from dependency import PIN_FILES, REPO, SHA, dispatch, gh


def git(*args):
    return subprocess.check_output(["git", *args], text=True).strip()


def propose(kind, base, patch):
    if not SHA.fullmatch(base):
        raise SystemExit("Invalid updater base SHA")
    branch = {"pins": "automation/dependency-pins", "security": "automation/security-fixes"}[kind]
    allowed = PIN_FILES if kind == "pins" else {"requirements.txt"}
    existing = json.loads(gh("pr", "list", "--repo", REPO, "--state", "open", "--base", "deps",
                             "--head", branch, "--json", "number,headRefOid"))
    if existing:
        dispatch(existing[0]["number"], existing[0]["headRefOid"])
        return
    if not patch.stat().st_size:
        return
    git("fetch", "origin", "deps")
    if git("rev-parse", "FETCH_HEAD") != base:
        raise SystemExit("deps moved while the update was being prepared")
    git("checkout", "--detach", base)
    git("apply", "--index", str(patch.resolve()))
    changed = set(git("diff", "--cached", "--name-only").splitlines())
    if not changed or not changed <= allowed:
        raise SystemExit("Updater patch contains unexpected paths")
    git("-c", "user.name=github-actions[bot]", "-c",
        "user.email=41898282+github-actions[bot]@users.noreply.github.com", "commit",
        "-m", "Update pinned build tools" if kind == "pins" else "Fix vulnerable Python dependencies")
    git("-c", "credential.helper=", "-c", "credential.helper=!gh auth git-credential",
        "push", "origin", f"HEAD:refs/heads/{branch}")
    args = ["pr", "create", "--repo", REPO, "--base", "deps", "--head", branch,
            "--title", "Update pinned build tools" if kind == "pins" else "Fix vulnerable Python dependencies"]
    verified = patch.parent / "advisories.json"
    if kind == "security":
        body = "Trivy findings with fixes verified against PyPI.\n\n<!-- trivy-findings: "
        body += json.dumps(json.loads(verified.read_text()), separators=(",", ":")) + " -->"
    else:
        body = "Refresh pinned upstream releases, checksums and the Ubuntu image digest."
    gh(*args, "--body", body)
    pr = json.loads(gh("pr", "view", branch, "--repo", REPO, "--json", "number,headRefOid"))
    dispatch(pr["number"], pr["headRefOid"])


if __name__ == "__main__":
    propose(sys.argv[1], Path(sys.argv[2]).read_text().strip(), Path(sys.argv[3]))
