#!/bin/bash
set -euo pipefail
version="${1:?release version}"
build="${2:?version commit}"
source="${3:?source commit}"
tag="v$version"
[[ "$(git rev-parse "$build^")" == "$source" ]]
[[ "$(git show "$build:VERSION")" == "$version" ]]
python3 packaging/appimage/verify.py dist
(cd dist && sha256sum -c SHA256SUMS)
git fetch origin main
tip="$(git rev-parse FETCH_HEAD)"
git merge-base --is-ancestor "$source" "$tip"
git checkout --detach "$tip"
if ! git merge-base --is-ancestor "$build" HEAD; then
    git merge --no-edit "$build"
fi
existing="$(git ls-remote origin "refs/tags/$tag^{}" | cut -f1)"
if [[ -z "$existing" ]]; then
    git tag -a "$tag" "$build" -m "Release $version"
elif [[ "$existing" != "$build" ]]; then
    echo "Tag $tag points to a different source" >&2
    exit 1
fi
git push --atomic origin HEAD:refs/heads/main "refs/tags/$tag"
if ! gh release view "$tag" >/dev/null 2>&1; then
    gh release create "$tag" dist/* --verify-tag --latest --title "Yucha $version" --generate-notes
fi
python3 packaging/release/verify-upload.py "$tag" false
test "$(gh api "repos/$GITHUB_REPOSITORY/releases/latest" --jq .tag_name)" = "$tag"
bash packaging/release/sync-dev.sh
gh workflow run dev.yml --ref dev
