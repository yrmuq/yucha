# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
"""Freeze the dependency source and reserve one version per Friday cutoff."""

import json
import os
import re
import subprocess
from datetime import datetime, timedelta, timezone
from pathlib import Path

from bump import write_version
from notes import deps_notes

WEEK = timedelta(days=7)
VERSION = re.compile(r"v?(\d+)\.(\d+)\.(\d+)")
RESERVATION = "deps-week-"
PUBLICATION = "deps-published-"
LEDGER = ".github/allocated-versions.txt"
SOURCE = "yucha/__init__.py"


def git(*args):
    return subprocess.check_output(["git", *args], text=True).strip()


def push_tags(*tags):
    token = os.environ.get("YUCHA_RELEASE_TOKEN")
    if not token:
        raise SystemExit("YUCHA-RELEASE-001: The YUCHA_RELEASE_TOKEN secret is required to push prerelease tags.")
    subprocess.run(
        ["git", "-c", "credential.helper=", "-c", "credential.helper=!gh auth git-credential",
         "push", "--atomic", "origin", *(f"refs/tags/{tag}" for tag in tags)],
        env={**os.environ, "GH_TOKEN": token}, check=True,
    )


def cutoff(created):
    created = created.astimezone(timezone.utc)
    date = created.replace(hour=17, minute=0, second=0, microsecond=0)
    date -= timedelta(days=(date.weekday() - 4) % 7)
    return date - WEEK if date > created else date


def tip_at(branch, moment):
    return git("rev-list", "--first-parent", "-1", "--before=" + moment.isoformat(), branch)


def next_version(stable, records):
    major, minor, _ = stable
    patches = (int(match[3]) for value in records if (match := VERSION.fullmatch(value))
               and (int(match[1]), int(match[2])) == (major, minor))
    return f"{major}.{minor}.{max(patches, default=0) + 1}"


def read_version(ref):
    text = git("show", f"{ref}:{SOURCE}")
    version = re.search(r'^__version__ = "(\d+\.\d+\.\d+)"$', text, re.MULTILINE)
    if not version:
        raise SystemExit(f"Missing application version at {ref}")
    return tuple(map(int, version[1].split(".")))


def write_outputs(**values):
    with Path(os.environ["GITHUB_OUTPUT"]).open("a") as out:
        for key, value in values.items():
            out.write(f"{key}={value}\n")


def main():
    repo = os.environ["GITHUB_REPOSITORY"]
    run = os.environ["GITHUB_RUN_ID"]
    created = subprocess.check_output(
        ["gh", "api", f"repos/{repo}/actions/runs/{run}", "--jq", ".created_at"], text=True).strip()
    date = cutoff(datetime.fromisoformat(created))
    reservation = RESERVATION + date.date().isoformat()
    publication = PUBLICATION + date.date().isoformat()
    git("fetch", "origin", "--tags", "main:refs/remotes/origin/main", "deps:refs/remotes/origin/deps")
    if git("tag", "--list", publication):
        print(f"Publication has already been recorded for {date.date()}")
        write_outputs(published="true")
        return
    if git("tag", "--list", reservation):
        state = json.loads(git("for-each-ref", "--format=%(contents)", f"refs/tags/{reservation}"))
        tag = "v" + state["version"]
        build = git("rev-parse", f"{reservation}^{{commit}}")
        if git("rev-parse", f"{build}^") != state["source"]:
            raise SystemExit("The reserved source no longer matches the build commit")
        if not git("tag", "--list", tag):
            git("tag", "-a", tag, "-m", state["notes"], build)
            push_tags(tag)
        if git("rev-parse", f"{tag}^{{commit}}") != build:
            raise SystemExit("The prerelease tag does not match the reservation")
    else:
        source = tip_at("origin/deps", date)
        if not source or source == tip_at("origin/deps", date - WEEK):
            print("No changes reached deps between Friday cutoffs")
            return
        stable = tip_at("origin/main", date)
        records = git("tag", "--list", "v*").splitlines()
        records += git("show", f"origin/deps:{LEDGER}").splitlines()
        for existing in git("tag", "--list", RESERVATION + "*").splitlines():
            contents = git("for-each-ref", "--format=%(contents)", f"refs/tags/{existing}")
            records.append(json.loads(contents)["version"])
        version = next_version(read_version(stable), records)
        tag = "v" + version
        notes = deps_notes(git("diff", stable, source, "--", "requirements.txt", ".github", "packaging/appimage/build.sh"))
        if not notes:
            notes = "Weekly dependency snapshot."
        git("checkout", "--detach", source)
        write_version(version)
        git("add", SOURCE)
        git("commit", "-m", f"Version {version}.")
        build = git("rev-parse", "HEAD")
        git("tag", "-a", tag, "-m", notes)
        git("tag", "-a", reservation, "-m", json.dumps({"source": source, "version": version, "notes": notes}))
        push_tags(tag, reservation)

    published = subprocess.run(
        ["gh", "release", "view", tag, "--repo", repo, "--json", "isDraft,isPrerelease"],
        text=True, capture_output=True)
    if published.returncode == 0:
        release = json.loads(published.stdout)
        if release["isDraft"] or not release["isPrerelease"]:
            raise SystemExit("The reserved tag already has an unexpected release")
        git("tag", publication, build)
        push_tags(publication)
        print(f"{tag} was already published")
        published = "true"
    elif "release not found" in published.stderr.lower():
        published = "false"
    else:
        raise SystemExit(published.stderr)
    write_outputs(source=git("rev-parse", f"{build}^"), build=build, tag=tag,
                  publication=publication, published=published)


if __name__ == "__main__":
    main()
