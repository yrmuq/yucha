#!/bin/bash
set -euo pipefail

version="${1:?release version}"
app=org.yqhome.yucha
branch=stable
ref="app/$app/x86_64/$branch"
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
old="$(gh api "repos/$GITHUB_REPOSITORY/releases/latest" --jq '.tag_name')"
if gh release view "$old" --json assets --jq '.assets[].name' | grep -Fxq Yucha-x86_64.flatpak; then
    gh release download "$old" --pattern Yucha-x86_64.flatpak --dir "$scratch"
    flatpak install --user --noninteractive --bundle "$scratch/Yucha-x86_64.flatpak"
    previous="$(flatpak info --user --show-commit "$ref")"
    origin="$(flatpak info --user --show-origin "$ref")"
    config="$HOME/.var/app/$app/config/yucha"
    mkdir -p "$config"
    printf 'flatpak-update-test\n' > "$config/update-check"
    flatpak update --user --noninteractive "$ref"
    test "$previous" != "$(flatpak info --user --show-commit "$ref")"
    test "$origin" = "$(flatpak info --user --show-origin "$ref")"
    grep -Fxq flatpak-update-test "$config/update-check"
    flatpak uninstall --user --noninteractive "$ref"
else
    echo "No previous stable Flatpak is available for an in-place update test." >> "$GITHUB_STEP_SUMMARY"
fi
flatpak install --user --noninteractive --from dist/Yucha.flatpakref
test "$(flatpak run --user --command=cat "$ref" /app/lib/yucha/payload/VERSION)" = "$version"
