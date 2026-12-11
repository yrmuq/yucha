# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
"""Validate dependency pull requests before a trusted job writes to main."""

import json
import os
import re
import subprocess
from pathlib import Path

SHA = re.compile(r"[a-f0-9]{40}")
REPO = os.environ.get("GITHUB_REPOSITORY")
BOT = "github-actions[bot]"
DEPENDABOT = "dependabot[bot]"
PIN_FILES = {"packaging/appimage/build.sh", "packaging/appimage/build-ci.sh",
             "packaging/appimage/smoke-container.sh", "packaging/flatpak/build.sh",
             ".github/actions/build/action.yml"}
SECURITY_FILES = {"requirements.txt", ".trivyignore.yaml"}


def gh(*args):
    return subprocess.check_output(["gh", *args], text=True)


def api(path):
    return json.loads(gh("api", f"repos/{REPO}/{path}"))


def pull(number):
    return api(f"pulls/{int(number)}")


def allowed(pr, base="main"):
    login = pr["user"]["login"]
    namespace = pr["head"]["ref"]
    owner = pr["head"]["repo"]
    return (pr["state"] == "open" and not pr["draft"] and pr["base"]["ref"] == base
            and owner and owner["full_name"] == REPO
            and ((login == DEPENDABOT and namespace.startswith("dependabot/"))
                 or (login == BOT and namespace in
                     {"automation/dependency-pins", "automation/security-fixes", "automation/security-fixes-major"})))


def valid_file(pr, path):
    if pr["user"]["login"] == DEPENDABOT:
        return (path in {"requirements.txt", ".github/actions/build/action.yml", ".github/dependabot.yml"}
                or re.fullmatch(r"\.github/workflows/[\w-]+\.ya?ml", path) is not None)
    if pr["head"]["ref"] == "automation/dependency-pins":
        return path in PIN_FILES or re.fullmatch(r"\.github/workflows/[\w-]+\.yml", path) is not None
    return path in SECURITY_FILES


def validate_files(pr):
    files = json.loads(gh("api", "--paginate", "--slurp",
                          f"repos/{REPO}/pulls/{pr['number']}/files?per_page=100"))
    files = [file for page in files for file in page]
    if not files or any(not valid_file(pr, file["filename"]) or file["status"] not in {"modified", "added", "removed"} for file in files):
        raise SystemExit("The dependency PR changes files outside the configured updater's scope")


def trusted_event():
    return json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text())


def dispatch(number, head):
    if not SHA.fullmatch(head):
        raise SystemExit("Invalid dependency PR head SHA")
    gh("workflow", "run", "merge-deps.yml", "--repo", REPO, "--ref", "main",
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


def dependency_majors(filename, text):
    if filename == "requirements.txt":
        return {name.lower().replace("_", "-"): int(major) for name, major in re.findall(
            r"^([a-zA-Z0-9_.-]+)(?:\[[^\]]+\])?\s*(?:>=|==|~=|>)\s*(\d+)", text, re.M)}
    return {action: int(major) for action, major in re.findall(
        r"uses:\s+([\w./-]+)@[0-9a-f]{40} # v(\d+)\.\d+\.\d+", text)}


def major_update(pr):
    if pr["user"]["login"] != DEPENDABOT:
        return bool(pr["head"]["ref"].endswith("-major"))
    files = json.loads(gh("api", "--paginate", "--slurp",
                          f"repos/{REPO}/pulls/{pr['number']}/files?per_page=100"))
    for file in (file for page in files for file in page):
        if file["status"] != "modified":
            return True
        patch = file.get("patch", "")
        filename = file["filename"]
        before = dependency_majors(filename, "\n".join(line[1:] for line in patch.splitlines()
                                                           if line.startswith("-")))
        after = dependency_majors(filename, "\n".join(line[1:] for line in patch.splitlines()
                                                          if line.startswith("+")))
        if not before or before != after:
            return True
    return False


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
    if major_update(pr):
        print("Dependency update requires manual review")
        return
    gh("pr", "merge", str(pr["number"]), "--repo", REPO, "--merge",
       "--match-head-commit", state["head"], "--delete-branch")
    gh("workflow", "run", "sync-main.yml", "--repo", REPO, "--ref", "main")


if __name__ == "__main__":
    import sys

    {"prepare": prepare, "merge": merge}[sys.argv[1]]()
