#!/bin/sh
# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
set -eu
cd "$(dirname "$0")/../.."
if [ -f dist/yucha-x86_64-test.flatpak ]; then
    echo "Flatpak publication is on hold until explicitly requested." >&2
    exit 1
fi
python3 packaging/appimage/verify.py dist --channel draft
current="$(git ls-remote origin refs/heads/dev | cut -f1)"
if [ "$current" != "$GITHUB_SHA" ]; then
    echo "Skipping superseded draft build $GITHUB_SHA"
    exit 0
fi
draft="$(gh release list --repo "$GITHUB_REPOSITORY" --limit 100 --json tagName,name,isDraft \
    --jq '.[] | select(.isDraft and .name == "yucha dev") | .tagName' | head -n 1)"
version="$(python3 -c 'from yucha import __version__; print(__version__)')"
printf 'Development build from dev.\nVersion: %s\nCommit: %s\n' "$version" "$GITHUB_SHA" > notes.md
if [ -z "$draft" ]; then
    # GitHub leaves the tag uncreated while this release remains a draft.
    draft=dev
    gh release create "$draft" --draft --target "$GITHUB_SHA" --title "yucha dev" \
        --notes-file notes.md --repo "$GITHUB_REPOSITORY"
fi
gh release upload "$draft" dist/* --clobber --repo "$GITHUB_REPOSITORY"
assets="$(gh release view "$draft" --repo "$GITHUB_REPOSITORY" --json assets --jq '.assets[].name')"
printf '%s\n' "$assets" | while IFS= read -r asset; do
    if [ -n "$asset" ] && [ ! -f "dist/$asset" ]; then
        gh release delete-asset "$draft" "$asset" --yes --repo "$GITHUB_REPOSITORY"
    fi
done
gh release edit "$draft" --draft --target "$GITHUB_SHA" --notes-file notes.md --repo "$GITHUB_REPOSITORY"

python3 packaging/release/verify-upload.py "$draft" true
