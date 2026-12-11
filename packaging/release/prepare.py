"""Select, version and reserve a stable release without publishing it."""
import json
import os
import re
import subprocess
from datetime import datetime, timedelta, timezone
from pathlib import Path

from bump import write_version
from changes import program_changes

VERSION_TAG = re.compile(r"v(\d+)\.(\d+)\.(\d+)")
WEEK_TAG = "stable-week-"
LEDGER = ".github/allocated-versions.txt"


def run(*args):
    return subprocess.check_output(args, text=True).strip()


def git(*args):
    return run("git", *args)


def github(*args):
    return run("gh", *args)


def cutoff(created):
    date = created.replace(hour=17, minute=0, second=0, microsecond=0)
    date -= timedelta(days=(date.weekday() - 4) % 7)
    return date if date <= created else date - timedelta(days=7)


def main_at(repo, date):
    pages = json.loads(github(
        "api", "--paginate", "--slurp",
        f"repos/{repo}/activity?ref=refs/heads/main&direction=desc&per_page=100",
    ))
    for page in pages:
        for activity in page:
            if (datetime.fromisoformat(activity["timestamp"]) <= date
                    and activity["after"] != "0" * 40):
                return git("rev-parse", activity["after"] + "^{commit}")
    raise SystemExit("Cannot establish the main tip at the release cutoff")


def latest_stable(repo):
    result = subprocess.run(
        ["gh", "api", f"repos/{repo}/releases/latest", "--jq", ".tag_name"],
        text=True, capture_output=True,
    )
    if result.returncode == 0:
        return result.stdout.strip()
    if "HTTP 404" in result.stderr:
        return None
    raise SystemExit(result.stderr)


def next_patch(current, allocated):
    major, minor, _ = current
    used = [int(match[3]) for value in allocated if (match := VERSION_TAG.fullmatch(value))
            and (int(match[1]), int(match[2])) == (major, minor)]
    return major, minor, 1 + max(used, default=0)


def outputs(**values):
    with Path(os.environ["GITHUB_OUTPUT"]).open("a") as out:
        for key, value in values.items():
            print(f"{key}={value}", file=out)


def main():
    owner_repo = os.environ["GITHUB_REPOSITORY"]
    event = os.environ["GITHUB_EVENT_NAME"]
    trigger_sha = os.environ["GITHUB_SHA"]
    event_path = Path(os.environ["GITHUB_EVENT_PATH"])
    latest = latest_stable(owner_repo)
    reservation = None
    if event == "push":
        if git("show", "-s", "--format=%s", trigger_sha) != "Merge branch 'dev'":
            print("Skipping push without a dev merge")
            return
        if len(git("rev-list", "--parents", "-n", "1", trigger_sha).split()) != 3:
            raise SystemExit("The release merge must have two parents")
        source = trigger_sha
    else:
        started = github("api", f"repos/{owner_repo}/actions/runs/{os.environ['GITHUB_RUN_ID']}",
                         "--jq", ".created_at")
        date = cutoff(datetime.fromisoformat(started).astimezone(timezone.utc))
        reservation = WEEK_TAG + date.date().isoformat()
        found = git("tag", "--list", reservation)
        if found:
            build = git("rev-parse", f"{reservation}^{{commit}}")
            version = git("show", f"{build}:VERSION")
            existing = subprocess.run(
                ["gh", "api", f"repos/{owner_repo}/releases/tags/v{version}", "--jq",
                 "if .draft or .prerelease then error(\"Unexpected release channel\") else .tag_name end"],
                capture_output=True, text=True,
            )
            if existing.returncode == 0:
                print(f"Release v{version} has already been published for this cutoff")
                outputs(published="true", version=version)
                return
            if "HTTP 404" not in existing.stderr:
                raise SystemExit(existing.stderr)
            if latest and subprocess.run(
                ["git", "merge-base", "--is-ancestor", f"{build}^", latest]
            ).returncode == 0:
                print("The reserved source has been superseded by a stable release")
                return
            outputs(source=git("rev-parse", f"{build}^"), build=build, version=version)
            return
        source = main_at(owner_repo, date)
    prior = latest or (json.loads(event_path.read_text())["before"] if event == "push" else f"{source}^")
    if prior == "0" * 40:
        prior = git("hash-object", "-t", "tree", "/dev/null")
    if latest and subprocess.run(["git", "merge-base", "--is-ancestor", source, latest]).returncode == 0:
        print("The selected source is already included in stable")
        return
    if not program_changes(prior, source):
        print("Skipping release without program changes")
        return
    git("checkout", "--detach", source)
    current = tuple(map(int, Path("VERSION").read_text().split(".")))
    allocated = set(git("tag", "--list", "v*").splitlines())
    records = Path(LEDGER)
    if records.exists():
        allocated.update("v" + value.removeprefix("v") for value in records.read_text().splitlines())
    for tag in git("tag", "--list", WEEK_TAG + "*").splitlines():
        allocated.add("v" + git("show", f"{tag}:VERSION"))
    version = next_patch(current, allocated) if reservation else (current[0], current[1] + 1, 0)
    number = ".".join(map(str, version))
    tag = "v" + number
    if tag in allocated:
        raise SystemExit(f"Version {tag} has already been allocated")
    write_version(number)
    records.write_text("\n".join(sorted(allocated | {tag})) + "\n")
    git("add", "VERSION", LEDGER)
    git("commit", "-m", f"Version {number}.")
    build = git("rev-parse", "HEAD")
    if reservation:
        git("tag", reservation, build)
        git("fetch", "origin", "main")
        tip = git("rev-parse", "FETCH_HEAD")
        git("merge-base", "--is-ancestor", source, tip)
        git("checkout", "--detach", tip)
        records.write_text("\n".join(sorted(allocated | {tag})) + "\n")
        git("add", LEDGER)
        git("commit", "-m", f"Reserve the stable version {number}.")
        git("push", "--atomic", "origin", "HEAD:refs/heads/main", f"refs/tags/{reservation}")
    outputs(source=source, build=build, version=number)


if __name__ == "__main__":
    main()
