#!/bin/bash
# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
set -euo pipefail

source_dir="${1:?checkout path}"
output="${2:?report path}"
target="${3:?source SHA}"
test "$(git -C "$source_dir" rev-parse HEAD)" = "$target"
mkdir -p "$output"
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT

TRIVY_VERSION=0.77.0
TRIVY_SHA=c9504e6ff8184b91e8e7266c84ad8538f76347f1e5488e07cb083855883cd9a6
curl -fsSLo "$scratch/trivy.tar.gz" --retry 3 \
    "https://github.com/aquasecurity/trivy/releases/download/v$TRIVY_VERSION/trivy_${TRIVY_VERSION}_Linux-64bit.tar.gz"
echo "$TRIVY_SHA  $scratch/trivy.tar.gz" | sha256sum --check
tar -xzf "$scratch/trivy.tar.gz" -C "$scratch" trivy
trivy="$scratch/trivy"
flags=(--cache-dir "$scratch/cache" --timeout 15m)
"$trivy" fs "${flags[@]}" --download-db-only
"$trivy" fs "${flags[@]}" --skip-db-update --scanners vuln --format json \
    --output "$output/repository.json" "$source_dir"

python3.12 -m pip install --disable-pip-version-check --dry-run --ignore-installed --only-binary=:all: \
    --report "$scratch/pip.json" -r "$source_dir/requirements.txt"
mkdir "$scratch/python"
python3.12 - "$scratch/pip.json" "$scratch/python/requirements.txt" <<'PY'
import json
import sys
from pathlib import Path

packages = json.loads(Path(sys.argv[1]).read_text())["install"]
Path(sys.argv[2]).write_text("".join(
    f"{item['metadata']['name']}=={item['metadata']['version']}\n" for item in packages))
PY
"$trivy" fs "${flags[@]}" --skip-db-update --scanners vuln --format json \
    --output "$output/python.json" "$scratch/python"
cp "$scratch/python/requirements.txt" "$output/constraints.txt"
printf '%s\n' "$target" > "$output/source"
