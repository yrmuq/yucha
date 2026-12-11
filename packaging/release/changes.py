"""Classify release inputs consistently across CI."""
import subprocess
import sys


def program_changes(base, head):
    paths = subprocess.check_output(
        ["git", "diff", "--name-only", "-z", base, head, "--"], text=True
    ).split("\0")
    return any(path and path not in {"README.md", "VERSION", ".trivyignore.yaml"}
               and not path.startswith((".github/", "docs/", "chit/", "assets/")) for path in paths)


if __name__ == "__main__":
    print(str(program_changes(*sys.argv[1:])).lower())
