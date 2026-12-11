# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
"""Write the application version used by release builds."""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def write_version(version):
    if re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version) is None:
        raise SystemExit("version is not X.Y.Z")
    (ROOT / "VERSION").write_text(version + "\n", encoding="utf-8")


def main():
    if len(sys.argv) != 2:
        raise SystemExit(2)
    write_version(sys.argv[1])


if __name__ == "__main__":
    main()
