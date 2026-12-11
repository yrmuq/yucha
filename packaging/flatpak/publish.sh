#!/bin/bash
set -euo pipefail
: "${FLATPAK_SIGNING_KEY:?Missing the Flatpak signing key}"
: "${FLATPAK_SIGNING_FINGERPRINT:?Missing the Flatpak signing fingerprint}"
export GNUPGHOME
GNUPGHOME="$(mktemp -d)"
stage="$(mktemp -d)"
trap 'gpgconf --kill gpg-agent; rm -rf "$GNUPGHOME" "$stage"' EXIT
printf '%s' "$FLATPAK_SIGNING_KEY" | gpg --batch --import
gpg --batch --list-secret-keys "$FLATPAK_SIGNING_FINGERPRINT" >/dev/null
tar -C "$stage" -xf flatpak-stage.tar
app=org.yqhome.yucha
remote=https://yrmuq.github.io/yucha/flatpak
runtime=https://dl.flathub.org/repo/flathub.flatpakrepo
mkdir -p site/flatpak
touch site/.nojekyll
ostree --repo=site/flatpak init --mode=archive
previous="$(gh api "repos/$GITHUB_REPOSITORY/releases/latest" --jq .tag_name)"
previous_digest="$(gh api "repos/$GITHUB_REPOSITORY/releases/tags/$previous" \
    --jq '.assets[] | select(.name == "Yucha-x86_64.flatpak") | .digest')"
if [[ -n "$previous_digest" ]]; then
    [[ "$previous_digest" =~ ^sha256:[0-9a-f]{64}$ ]]
    gh release download "$previous" --pattern Yucha-x86_64.flatpak --dir "$stage"
    printf '%s  %s\n' "${previous_digest#sha256:}" "$stage/Yucha-x86_64.flatpak" | sha256sum -c
    flatpak build-import-bundle site/flatpak "$stage/Yucha-x86_64.flatpak"
fi
flatpak build-export --arch=x86_64 --gpg-sign="$FLATPAK_SIGNING_FINGERPRINT" \
    --gpg-homedir="$GNUPGHOME" site/flatpak "$stage/app" stable
flatpak build-update-repo --generate-static-deltas --static-delta-jobs=2 --prune --prune-depth=1 \
    --gpg-sign="$FLATPAK_SIGNING_FINGERPRINT" \
    --gpg-homedir="$GNUPGHOME" site/flatpak
gpg --batch --export "$FLATPAK_SIGNING_FINGERPRINT" > site/flatpak/yucha.gpg
test -s site/flatpak/summary.sig
test -s site/flatpak/yucha.gpg
cat > dist/Yucha.flatpakref <<REF
[Flatpak Ref]
Name=$app
Title=Yucha
Branch=stable
Url=$remote
SuggestRemoteName=yucha
RuntimeRepo=$runtime
IsRuntime=false
GPGKey=$(base64 -w0 site/flatpak/yucha.gpg)
REF
flatpak build-bundle --arch=x86_64 --repo-url="$remote" --runtime-repo="$runtime" \
    --gpg-keys=site/flatpak/yucha.gpg site/flatpak dist/Yucha-x86_64.flatpak "$app" stable
cd dist
sha256sum Yucha-x86_64.AppImage Yucha-x86_64.AppImage.zsync Yucha-x86_64.flatpak Yucha.flatpakref > SHA256SUMS
sha256sum -c SHA256SUMS
