# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
"""Validate dependency pull requests before a trusted job writes to deps."""

import json
import os
import re
import subprocess
from pathlib import Path

SHA = re.compile(r"[a-f0-9]{40}")
REPO = os.environ.get("GITHUB_REPOSITORY")
BOT = "github-actions[bot]"
DEPENDABOT = "dependabot[bot]"
PIN_FILES = {"packaging/appimage/build.sh"}
SECURITY_FILES = {"requirements.txt", ".trivyignore.yaml"}


def gh(*args):
    return subprocess.check_output(["gh", *args], text=True)


def api(path):
    return json.loads(gh("api", f"repos/{REPO}/{path}"))


def pull(number):
    return api(f"pulls/{int(number)}")


def allowed(pr, base="deps"):
    login = pr["user"]["login"]
    namespace = pr["head"]["ref"]
    owner = pr["head"]["repo"]
    return (pr["state"] == "open" and not pr["draft"] and pr["base"]["ref"] == base
            and owner and owner["full_name"] == REPO
            and ((login == DEPENDABOT and namespace.startswith("dependabot/"))
                 or (login == BOT and base == "deps" and namespace in
                     {"automation/dependency-pins", "automation/security-fixes"})))


def valid_file(pr, path):
    if pr["user"]["login"] == DEPENDABOT:
        return (path in {"requirements.txt", ".github/actions/build/action.yml", "packaging/appimage/Dockerfile"}
                or re.fullmatch(r"\.github/workflows/[\w-]+\.ya?ml", path) is not None)
    if pr["head"]["ref"] == "automation/dependency-pins":
        return path in PIN_FILES
    return path in SECURITY_FILES


def validate_files(pr):
    files = json.loads(gh("api", "--paginate", "--slurp",
                          f"repos/{REPO}/pulls/{pr['number']}/files?per_page=100"))
    files = [file for page in files for file in page]
    if not files or any(file["status"] != "modified" or not valid_file(pr, file["filename"]) for file in files):
        raise SystemExit("The dependency PR changes files outside the configured updater's scope")


def trusted_event():
    return json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text())


def dispatch(number, head):
    if not SHA.fullmatch(head):
        raise SystemExit("Invalid dependency PR head SHA")
    gh("workflow", "run", "dependency-checks.yml", "--repo", REPO, "--ref", "main",
       "-f", f"pr={int(number)}", "-f", f"head={head}")


def prepare():
    event = trusted_event()
    if "pull_request" in event:
        number = event["pull_request"]["number"]
        expected = event["pull_request"]["head"]["sha"]
    else:
        number = int(os.environ["PR_NUMBER"])
        expected = os.environ["PR_HEAD"]
    pr = pull(number)
    if not allowed(pr) or pr["head"]["sha"] != expected:
        print("The checked revision is no longer the head of an approved updater PR")
        return
    validate_files(pr)
    source = pr["merge_commit_sha"]
    if not source or not SHA.fullmatch(source) or pr["mergeable"] is False:
        raise SystemExit("GitHub has no conflict-free merge commit for this dependency PR")
    values = {"number": number, "head": expected, "source": source, "base": pr["base"]["sha"]}
    with Path(os.environ["GITHUB_OUTPUT"]).open("a") as out:
        for key, value in values.items():
            out.write(f"{key}={value}\n")
    Path("dependency-candidate.json").write_text(json.dumps(values))


def merge():
    state = json.loads(Path("dependency-candidate.json").read_text())
    pr = pull(state["number"])
    if not allowed(pr) or pr["head"]["sha"] != state["head"]:
        print("The verified PR has changed or closed")
        return
    validate_files(pr)
    if pr["mergeable"] is False:
        print("The dependency PR has merge conflicts")
        return
    if pr["base"]["sha"] != state["base"] or pr["merge_commit_sha"] != state["source"]:
        print("The merge result changed while checks ran; requesting fresh checks")
        dispatch(pr["number"], pr["head"]["sha"])
        return
    gh("pr", "merge", str(pr["number"]), "--repo", REPO, "--merge",
       "--match-head-commit", state["head"], "--delete-branch")


def route():
    event = trusted_event()["pull_request"]
    pr = pull(event["number"])
    if not allowed(pr, "main") or pr["head"]["sha"] != event["head"]["sha"]:
        return
    validate_files(pr)
    patch = gh("pr", "diff", str(pr["number"]), "--repo", REPO)
    if subprocess.run(["git", "apply", "--reverse", "--check", "-"], input=patch, text=True,
                      capture_output=True).returncode == 0:
        gh("pr", "close", str(pr["number"]), "--repo", REPO, "--delete-branch",
           "--comment", "The complete dependency patch is already present in deps.")
        return
    gh("pr", "edit", str(pr["number"]), "--repo", REPO, "--base", "deps")
    dispatch(pr["number"], pr["head"]["sha"])


if __name__ == "__main__":
    import sys

    {"prepare": prepare, "merge": merge, "route": route}[sys.argv[1]]()
