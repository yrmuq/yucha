#!/bin/sh
# Copyright (C) 2026 yrmuq
# SPDX-License-Identifier: GPL-3.0-or-later
set -eu
cd "$(dirname "$0")/../.."
if [ "${YUCHA_INCLUDE_FLATPAK:-false}" = true ]; then
    test -s dist/Yucha-x86_64.flatpak
else
    test ! -e dist/Yucha-x86_64.flatpak
fi
python3 packaging/appimage/verify.py dist --channel draft
current="$(git ls-remote origin refs/heads/dev | cut -f1)"
if [ "$current" != "$GITHUB_SHA" ]; then
    echo "Skipping superseded draft build $GITHUB_SHA"
    exit 0
fi
draft="$(gh release list --repo "$GITHUB_REPOSITORY" --limit 100 --json tagName,name,isDraft \
    --jq '.[] | select(.isDraft and (.name | ascii_downcase) == "yucha dev") | .tagName' | head -n 1)"
YUCHA_EXPECTED_VERSION="$(python3 -c 'from yucha import __version__; print(__version__)')"
export YUCHA_EXPECTED_VERSION
printf 'Development build from dev.\nVersion: %s\nCommit: %s\n' "$YUCHA_EXPECTED_VERSION" "$GITHUB_SHA" > notes.md
if [ -z "$draft" ]; then
    # GitHub leaves the tag uncreated while this release remains a draft.
    draft=dev-draft
    gh release create "$draft" --draft --target "$GITHUB_SHA" --title "yucha dev" \
        --notes-file notes.md --repo "$GITHUB_REPOSITORY"
elif [ "$draft" != dev-draft ]; then
    gh release edit "$draft" --draft --tag dev-draft --target "$GITHUB_SHA" --repo "$GITHUB_REPOSITORY"
    draft=dev-draft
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
