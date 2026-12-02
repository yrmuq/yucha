# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later

import json
import os
import sys
from pathlib import Path


def findings(folder):
    seen = set()
    for name in ("repository", "python"):
        report = json.loads((folder / f"{name}.json").read_text())
        if report.get("SchemaVersion") != 2:
            raise SystemExit(f"Unexpected Trivy report format: {name}")
        for result in report.get("Results", []):
            for issue in result.get("Vulnerabilities", []):
                key = (result.get("Type"), issue["VulnerabilityID"], issue["PkgName"],
                       issue["InstalledVersion"], issue.get("FixedVersion", ""))
                if key not in seen:
                    seen.add(key)
                    yield result, issue


def main():
    folder = Path(sys.argv[1])
    expected = sys.argv[2]
    if (folder / "source").read_text().strip() != expected:
        raise SystemExit("Trivy report SHA does not match the scanned commit")
    rows = list(findings(folder))
    summary = Path(os.environ["GITHUB_STEP_SUMMARY"])
    with summary.open("a") as out:
        out.write(f"## Trivy on `{expected}`\n\n")
        if not rows:
            out.write("No vulnerability findings.\n")
        else:
            out.write("| Severity | Advisory | Package | Platform | Installed | Fixed |\n"
                      "| --- | --- | --- | --- | --- | --- |\n")
            for target, issue in rows:
                values = (issue["Severity"], issue["VulnerabilityID"], issue["PkgName"], target["Type"],
                          issue["InstalledVersion"], issue.get("FixedVersion") or "Unfixed")
                out.write("| " + " | ".join(str(value).replace("|", "&#124;").replace("\n", " ")
                                           .replace("<", "&lt;").replace(">", "&gt;") for value in values) + " |\n")
    if "--release" in sys.argv and any(issue["Severity"] in {"HIGH", "CRITICAL"} and issue.get("FixedVersion")
                                      for _, issue in rows):
        raise SystemExit("Release blocked by a HIGH or CRITICAL finding with a released fix")


if __name__ == "__main__":
    main()
