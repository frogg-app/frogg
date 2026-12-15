#!/usr/bin/env bash
# Upload every file directly under <dir> to a GitHub release with release-upload.sh. Unless the
# calling run created the release (clobber=true), names already on it are skipped, never
# overwritten: published assets are immutable.
# Usage: release-upload-dir.sh <tag> <dir> <clobber:true|false>
set -euo pipefail
tag=$1 dir=$2 clobber=${3:-false}
here=$(cd "$(dirname "$0")" && pwd)
existing=$(gh release view "$tag" --json assets --jq '.assets[].name')
found=false
while IFS= read -r -d '' f; do
  found=true
  n=$(basename "$f")
  if [ "$clobber" != "true" ] && grep -qx -- "$n" <<<"$existing"; then
    echo "::warning::$n already on $tag; skipping"
    continue
  fi
  bash "$here/release-upload.sh" "$tag" "$f" "$clobber"
done < <(find "$dir" -maxdepth 1 -type f -print0 | sort -z)
if [ "$found" != true ]; then
  echo "::error::nothing to upload in $dir"
  exit 1
fi
