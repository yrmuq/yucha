# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later

import json
import os
import subprocess
import sys
import tempfile
from datetime import datetime, timedelta, timezone
from pathlib import Path


def main():
    source, constraints = sys.argv[1:]
    repo = os.environ["GITHUB_REPOSITORY"]
    recent = datetime.now(timezone.utc) - timedelta(hours=4)
    endpoint = (f"repos/{repo}/actions/workflows/trivy.yml/runs"
                f"?head_sha={source}&event=workflow_dispatch&status=success")
    response = subprocess.check_output(["gh", "api", endpoint], text=True)
    for run in json.loads(response)["workflow_runs"]:
        if datetime.fromisoformat(run["created_at"]) < recent:
            continue
        with tempfile.TemporaryDirectory() as working:
            artifact = subprocess.run(["gh", "run", "download", str(run["id"]), "--name", "trivy-report",
                                       "--repo", repo, "--dir", working], capture_output=True, text=True)
            if artifact.returncode:
                continue
            folder = Path(working)
            if ((folder / "source").read_text().strip() == source
                    and (folder / "purpose").read_text().strip() == "release"):
                Path(constraints).write_bytes((folder / "constraints.txt").read_bytes())
                print(f"Verified the fresh dev scan: {run['html_url']}")
                return
    raise SystemExit(f"No fresh, successful release Trivy scan for dev commit {source}")


if __name__ == "__main__":
    main()
