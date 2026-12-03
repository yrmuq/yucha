#!/bin/bash
# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
set -euo pipefail

source_dir="${1:?checkout path}"
output="${2:?report path}"
target="${3:?source SHA}"
test "$(git -C "$source_dir" rev-parse HEAD)" = "$target"
mkdir -p "$output" "$RUNNER_TEMP/trivy-python"
touch "$RUNNER_TEMP/trivy-no-ignore"

python3.12 -m pip install --disable-pip-version-check --dry-run --ignore-installed --only-binary=:all: \
    --report "$RUNNER_TEMP/trivy-pip.json" -r "$source_dir/requirements.txt"
python3.12 - "$RUNNER_TEMP/trivy-pip.json" "$output/constraints.txt" <<'PY'
import json
import sys
from pathlib import Path

packages = json.loads(Path(sys.argv[1]).read_text())["install"]
Path(sys.argv[2]).write_text("".join(
    f"{item['metadata']['name']}=={item['metadata']['version']}\n" for item in packages))
PY
cp "$output/constraints.txt" "$RUNNER_TEMP/trivy-python/requirements.txt"
printf '%s\n' "$target" > "$output/source"
