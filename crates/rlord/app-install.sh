#!/usr/bin/env bash
# Download the Mac app's release files for `rlord app install`:
#
#   app-install.sh VERSION DIR
#
# Puts rlord-app-vVERSION-aarch64-apple-darwin.dmg and SHA256SUMS from the
# GitHub release vVERSION into DIR. Uses the GitHub CLI when it's logged in
# (needed while the repo is private), else plain curl, as update.sh does.
# With `gh` at hand it also checks the image's build provenance
# (`gh attestation verify`); only stable releases carry the app.
#
# Download only: rlord checks the image against SHA256SUMS, mounts it, and
# checks the app's code signature (the project's Developer ID team and the
# app's identifier) before copying it into place. Compiled into rlord
# (crates/rlord/src/app_install.rs).
set -euo pipefail
repo=robot-lord/robot-overlord
version=${1:?VERSION}
dir=${2:?DIR}
tag=v$version
asset="rlord-app-$tag-aarch64-apple-darwin.dmg"

use_gh=0
if command -v gh >/dev/null && gh auth status >/dev/null 2>&1; then use_gh=1; fi

if [[ $use_gh == 1 ]]; then
  gh release download "$tag" -R "$repo" -p "$asset" -p SHA256SUMS -D "$dir"
  gh attestation verify "$dir/$asset" -R "$repo" >/dev/null ||
    { echo "$asset has no valid build provenance for $repo" >&2; exit 1; }
else
  base="https://github.com/$repo/releases/download/$tag"
  curl -fsSL -o "$dir/$asset" "$base/$asset"
  curl -fsSL -o "$dir/SHA256SUMS" "$base/SHA256SUMS"
fi
