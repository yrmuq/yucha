# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later

import json
import os
import re
import subprocess
import sys
from pathlib import Path

from dependency import PIN_FILES, REPO, SECURITY_FILES, SHA, dispatch, gh


def git(*args):
    return subprocess.check_output(["git", *args], text=True).strip()


def propose(kind, base, patch):
    if not SHA.fullmatch(base):
        raise SystemExit("Invalid updater base SHA")
    branch = {"pins": "automation/dependency-pins", "security": "automation/security-fixes",
              "security-major": "automation/security-fixes-major"}[kind]
    allowed = PIN_FILES if kind == "pins" else SECURITY_FILES
    existing = json.loads(gh("pr", "list", "--repo", REPO, "--state", "open", "--base", "main",
                             "--head", branch, "--json", "number,headRefOid"))
    if existing:
        dispatch(existing[0]["number"], existing[0]["headRefOid"])
        return
    if not patch.stat().st_size:
        return
    git("fetch", "origin", "main")
    if git("rev-parse", "FETCH_HEAD") != base:
        raise SystemExit("main moved while the update was being prepared")
    git("checkout", "--detach", base)
    git("apply", "--index", str(patch.resolve()))
    changed = set(git("diff", "--cached", "--name-only").splitlines())
    workflows = {path for path in changed if re.fullmatch(r"\.github/workflows/[\w-]+\.yml", path)}
    if not changed or not changed <= allowed | (workflows if kind == "pins" else set()):
        raise SystemExit("Updater patch contains unexpected paths")
    title = "Update pinned build tools" if kind == "pins" else "Update vulnerable dependencies and Trivy waivers"
    if kind == "security-major":
        title = "Review major dependency upgrades for verified Trivy findings"
    git("-c", "user.name=github-actions[bot]", "-c",
        "user.email=41898282+github-actions[bot]@users.noreply.github.com", "commit",
        "-m", title)
    env = os.environ.copy()
    if workflows:
        env["GH_TOKEN"] = env["PLATFORM_PUSH_TOKEN"]
    subprocess.run(["git", "-c", "credential.helper=", "-c", "credential.helper=!gh auth git-credential",
                    "push", "origin", f"HEAD:refs/heads/{branch}"], env=env, check=True)
    args = ["pr", "create", "--repo", REPO, "--base", "main", "--head", branch,
            "--title", title]
    verified = patch.with_suffix(".json")
    if kind.startswith("security"):
        body = "Apply verified Python fixes and remove expired or obsolete Trivy waivers.\n\n<!-- trivy-findings: "
        body += json.dumps(json.loads(verified.read_text()), separators=(",", ":")) + " -->"
    else:
        body = "Refresh verified build tools, GitHub-hosted runners, smoke images and the Flatpak runtime."
    gh(*args, "--body", body)
    pr = json.loads(gh("pr", "view", branch, "--repo", REPO, "--json", "number,headRefOid"))
    dispatch(pr["number"], pr["headRefOid"])


if __name__ == "__main__":
    propose(sys.argv[1], Path(sys.argv[2]).read_text().strip(), Path(sys.argv[3]))
