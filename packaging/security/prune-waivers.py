# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
"""Remove expired or unmatched vulnerability waivers after a successful scan."""

import json
import subprocess
import sys
from pathlib import Path

from report import ignored_findings


def main():
    report = Path(sys.argv[1])
    path = Path(".trivyignore.yaml")
    config = json.loads((report / "waivers.json").read_text()) or {}
    active = {(issue["VulnerabilityID"], statement) for issue, statement in ignored_findings(report)}
    previous = config.get("vulnerabilities", [])
    kept = [entry for entry in previous if (str(entry["id"]), entry.get("statement", "")) in active]
    if kept == previous:
        return
    config["vulnerabilities"] = kept
    rendered = subprocess.check_output(
        ["ruby", "-rjson", "-ryaml", "-e", "puts YAML.dump(JSON.parse(STDIN.read))"],
        input=json.dumps(config), text=True)
    path.write_text(rendered)


if __name__ == "__main__":
    main()
