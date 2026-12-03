# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later

import json
import os
import sys
from datetime import datetime, timezone
from pathlib import Path


def targets(folder):
    for name in ("repository", "python"):
        report = json.loads((folder / f"{name}.json").read_text())
        if report.get("SchemaVersion") != 2:
            raise SystemExit(f"Unexpected Trivy report format: {name}")
        yield from report.get("Results", [])


def findings(folder):
    seen = set()
    for result in targets(folder):
        for issue in result.get("Vulnerabilities", []):
            key = (result.get("Type"), result.get("Target"), issue["VulnerabilityID"],
                   issue["PkgName"], issue["InstalledVersion"], issue.get("FixedVersion", ""))
            if key not in seen:
                seen.add(key)
                yield result, issue


def ignored_findings(folder):
    for result in targets(folder / "gate"):
        for record in result.get("ExperimentalModifiedFindings", []):
            issue = record.get("Finding") or {}
            if "VulnerabilityID" in issue and record.get("Source", "").endswith(".trivyignore.yaml"):
                yield issue, record.get("Statement", "")


def blocking(issue):
    return issue["Severity"] in {"HIGH", "CRITICAL"} and bool(issue.get("FixedVersion"))


def report_waivers(folder, out):
    waived = {(issue["VulnerabilityID"], statement) for issue, statement in ignored_findings(folder)
              if blocking(issue)}
    if not waived:
        return
    config = json.loads((folder / "waivers.json").read_text())
    today = datetime.now(timezone.utc).date().isoformat()
    out.write("\n### Active waivers for otherwise blocking findings\n\n")
    for entry in config.get("vulnerabilities", []):
        advisory = str(entry["id"])
        statement = entry.get("statement", "")
        expires = str(entry.get("expired_at", ""))
        if (advisory, statement) in waived and expires > today:
            out.write(f"- {advisory} (expires {expires}) — {statement}\n")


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
    if "--release" in sys.argv:
        gate = folder / "gate"
        if gate.is_dir():
            with summary.open("a") as out:
                report_waivers(folder, out)
            rows = list(findings(gate))
        candidates = [(target, issue) for target, issue in rows if blocking(issue)]
        if candidates:
            from fixes import verified_fixes

            python_targets = {"pip", "python-pkg"}
            has_other_fixes = any(target["Type"] not in python_targets for target, _ in candidates)
            if has_other_fixes or any(verified_fixes(candidates)):
                raise SystemExit("Release blocked by a HIGH or CRITICAL finding with a released fix")


if __name__ == "__main__":
    main()
